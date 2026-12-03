//! `rolekit desk create|list|close|record-defect|record-miss` and `rolekit events` (DSK-1 to DSK-14,
//! DSK-34, DSK-39). The desk lives in `rolekit.db`: each command loads the items inside one
//! `BEGIN IMMEDIATE` transaction, runs the in-memory `DeskStore` logic, and writes the result back.
use super::admission::{DeskRoster, DeskStore};
use super::caps::Caps;
use super::counters::Counters;
use super::expiry;
use super::fields::{
    AskOption, CALLER_REFUSED, CreateRequest, DeskItem, Door, Evidence, Kind, Refusal, Trigger,
};
use crate::clock;
use crate::doctor::DeskStat;
use crate::error::{ERR, Res, USAGE, fail};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::path::Path;

pub const MIGRATION: &str = include_str!("core.sql");
/// Time to live of a desk item with no `expires_at` of its own.
pub const DEFAULT_TTL_SECS: i64 = 30 * 86_400;
const TIME_KEYS: &[&str] = &[
    "created_at",
    "updated_at",
    "due_at",
    "latest_safe_answer_at",
    "reached_owner_at",
    "closed_at",
    "expires_at",
];

fn db_fail(e: rusqlite::Error) -> crate::error::Fail {
    crate::error::Fail {
        code: ERR,
        msg: format!("store: {e}"),
    }
}

/// The desk section of `roster.json` (optional): `desk.creators`, `desk.projects`, `desk.owner_role`,
/// `desk.caps{per_role, per_project, burst, burst_window_secs, owner_throughput_per_day, owner_share}`.
fn load_config(home: &Path) -> Res<(DeskRoster, Caps)> {
    let mut roster = DeskRoster {
        owner_role: "cos".into(),
        desk_creators: ["am", "operator"].map(String::from).into(),
        projects: ["proj-a", "proj-b", "proj-c"].map(String::from).into(),
    };
    let mut caps = Caps::default();
    let path = home.join("roster.json");
    let Ok(text) = std::fs::read_to_string(&path) else {
        return Ok((roster, caps));
    };
    let v: Value =
        serde_json::from_str(&text).or_else(|e| fail(ERR, format!("{}: {e}", path.display())))?;
    let Some(d) = v.get("desk") else {
        return Ok((roster, caps));
    };
    let list = |k: &str| {
        d.get(k).and_then(Value::as_array).map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(String::from))
                .collect()
        })
    };
    if let Some(o) = d.get("owner_role").and_then(Value::as_str) {
        roster.owner_role = o.into();
    }
    if let Some(c) = list("creators") {
        roster.desk_creators = c;
        roster.desk_creators.insert("operator".into());
    }
    if let Some(p) = list("projects") {
        roster.projects = p;
    }
    if let Some(c) = d.get("caps") {
        let n = |k: &str| c.get(k).and_then(Value::as_u64).map(|x| x as usize);
        caps.per_role = n("per_role").unwrap_or(caps.per_role);
        caps.per_project = n("per_project").unwrap_or(caps.per_project);
        caps.burst = n("burst").unwrap_or(caps.burst);
        caps.burst_window_secs = c
            .get("burst_window_secs")
            .and_then(Value::as_i64)
            .unwrap_or(caps.burst_window_secs);
        caps.owner_throughput_per_day = c
            .get("owner_throughput_per_day")
            .and_then(Value::as_f64)
            .unwrap_or(caps.owner_throughput_per_day);
        caps.owner_share = c
            .get("owner_share")
            .and_then(Value::as_f64)
            .filter(|s| *s > 0.0)
            .unwrap_or(caps.owner_share);
    }
    Ok((roster, caps))
}

fn load(conn: &Connection, home: &Path) -> Res<DeskStore> {
    let (roster, caps) = load_config(home)?;
    let mut s = DeskStore::new(roster, caps);
    s.strict_filter = true;
    let mut st = conn
        .prepare("SELECT data FROM desk_items ORDER BY rowid")
        .map_err(db_fail)?;
    let rows = st
        .query_map([], |r| r.get::<_, String>(0))
        .map_err(db_fail)?;
    for row in rows {
        let item: DeskItem = serde_json::from_str(&row.map_err(db_fail)?)
            .or_else(|e| fail(ERR, format!("desk item: {e}")))?;
        if let Some(n) = item
            .key
            .strip_prefix("DESK-")
            .and_then(|n| n.parse::<u32>().ok())
        {
            s.next_n = s.next_n.max(n + 1);
        }
        s.items.push(item);
    }
    Ok(s)
}

/// Writes the items back and appends the events that the command raised (STO-3).
fn save(conn: &Connection, s: &DeskStore) -> Res<()> {
    for i in &s.items {
        let data = serde_json::to_string(i).or_else(|e| fail(ERR, e.to_string()))?;
        conn.execute(
            "INSERT INTO desk_items (key, scope, dedupe_key, state, data) VALUES (?1,?2,?3,?4,?5)
             ON CONFLICT(key) DO UPDATE SET state = ?4, data = ?5",
            params![i.key, i.scope, i.dedupe_key, format!("{:?}", i.state), data],
        )
        .map_err(db_fail)?;
    }
    for e in &s.events {
        conn.execute(
            "INSERT INTO events (scope, kind, subject, detail_json, created_at) VALUES (?1,?2,?3,?4,?5)",
            params![e.scope, e.kind, "desk", json!({"detail": e.detail}).to_string(), clock::rfc3339(e.at)],
        )
        .map_err(db_fail)?;
    }
    Ok(())
}

/// Runs `f` on the loaded desk inside one write transaction; commits whatever `f` returns.
fn with_desk<T>(home: &Path, f: impl FnOnce(&mut DeskStore, &Connection) -> Res<T>) -> Res<T> {
    let conn = crate::db::open(home)?;
    crate::db::migrate(&conn)?;
    conn.execute_batch("BEGIN IMMEDIATE").map_err(db_fail)?;
    let run = (|| {
        let mut s = load(&conn, home)?;
        let out = f(&mut s, &conn)?;
        save(&conn, &s)?;
        Ok(out)
    })();
    match run {
        Ok(v) => {
            conn.execute_batch("COMMIT").map_err(db_fail)?;
            Ok(v)
        }
        Err(e) => {
            let _ = conn.execute_batch("ROLLBACK");
            Err(e)
        }
    }
}

fn refusal(r: &Refusal) -> i32 {
    eprintln!("refused {r}");
    Refusal::EXIT
}

/// The role of the caller: `operator` with no session, else the role of the active lease.
fn caller(conn: &Connection) -> Res<Option<(String, String)>> {
    let Some(id) = std::env::var("ROLEKIT_SESSION")
        .ok()
        .filter(|s| !s.is_empty())
    else {
        return Ok(Some(("operator".into(), String::new())));
    };
    Ok(crate::spawn::spec::get_active_lease_by_session(conn, &id)?.map(|l| (l.role_key, l.scope)))
}

fn text(v: &Value, k: &str) -> String {
    v.get(k).and_then(Value::as_str).unwrap_or("").to_string()
}

fn time(v: &Value, k: &str) -> Res<Option<i64>> {
    match v.get(k).and_then(Value::as_str) {
        None => Ok(None),
        Some(t) => match clock::parse_rfc3339(t) {
            Some(s) => Ok(Some(s)),
            None => fail(USAGE, format!("`{k}` is not an RFC 3339 time: {t:?}")),
        },
    }
}

fn parse_request(p: &Value, caller_role: &str) -> Res<CreateRequest> {
    let supplied = p
        .as_object()
        .map(|o| {
            o.keys()
                .filter(|k| CALLER_REFUSED.contains(&k.as_str()))
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    let options: Vec<AskOption> = p
        .get("options")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .map(|o| AskOption {
                    label: text(o, "label"),
                    effect: text(o, "effect"),
                    undo: o.get("undo").and_then(Value::as_str).map(String::from),
                })
                .collect()
        })
        .unwrap_or_default();
    let strings = |k: &str| -> Vec<String> {
        p.get(k)
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default()
    };
    let opt = |k: &str| Some(text(p, k)).filter(|s| !s.is_empty());
    let kind = match text(p, "kind").as_str() {
        "hands" => Kind::Hands,
        _ => Kind::Decision,
    };
    let evidence = match text(p, "filter_evidence").as_str() {
        "hands" => Some(Evidence::Hands),
        "owner-only" => Some(Evidence::OwnerOnly),
        _ => None,
    };
    let trigger = p.get("trigger").map(|t| Trigger {
        id: text(t, "id"),
        recorded: t.get("recorded").and_then(Value::as_bool).unwrap_or(false),
        live_waiter: t
            .get("live_waiter")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    });
    let one_way = super::filter::Registry::default().one_way_rows;
    let door = if options_one_way(&options, &one_way) {
        Door::OneWay
    } else {
        Door::TwoWay
    };
    Ok(CreateRequest {
        caller_role: caller_role.into(),
        scope: text(p, "scope"),
        project: text(p, "project"),
        kind: Some(kind),
        decision_kind: text(p, "decision_kind"),
        subject: text(p, "subject"),
        epoch: text(p, "epoch"),
        source_revision: text(p, "source_rev"),
        origin_order_id: opt("origin_order_id"),
        trigger,
        external_key: opt("external_key"),
        due_at: time(p, "external_due_at")?,
        execution_lead_secs: p.get("lead_secs").and_then(Value::as_i64).unwrap_or(0),
        title: text(p, "title"),
        description: text(p, "description"),
        options,
        recommended: p.get("recommended").and_then(Value::as_u64).unwrap_or(0) as usize,
        labels: strings("labels"),
        notes: text(p, "notes"),
        links: strings("links"),
        est_minutes: p
            .get("est_minutes")
            .and_then(Value::as_u64)
            .map(|n| n as u32),
        door: Some(door),
        supplied_code_fields: supplied,
        evidence,
        evidence_ref: opt("evidence_ref"),
        lookup_ran: !text(p, "lookup_proof").is_empty(),
        expires_at: time(p, "expires_at")?,
        money: p.get("has_money").and_then(Value::as_bool).unwrap_or(false),
        waiter: opt("waiter"),
    })
}

fn options_one_way(o: &[AskOption], one_way: &std::collections::HashSet<String>) -> bool {
    o.iter().any(|x| one_way.contains(&x.effect))
}

fn flag<'a>(rest: &'a [String], name: &str) -> Option<&'a str> {
    rest.iter()
        .position(|a| a == name)
        .and_then(|n| rest.get(n + 1))
        .map(String::as_str)
}

fn has(rest: &[String], name: &str) -> bool {
    rest.iter().any(|a| a == name)
}

fn create(home: &Path, rest: &[String]) -> Res<i32> {
    let Some(path) = flag(rest, "--payload") else {
        return fail(USAGE, "usage: rolekit desk create --payload FILE");
    };
    let body = std::fs::read_to_string(path).or_else(|e| fail(ERR, format!("{path}: {e}")))?;
    let p: Value = serde_json::from_str(&body).or_else(|e| fail(USAGE, format!("{path}: {e}")))?;
    let now = clock::now_secs()?;
    with_desk(home, |s, conn| {
        let who = caller(conn)?;
        let role = who.as_ref().map_or("unknown", |(r, _)| r.as_str());
        let mut req = parse_request(&p, role)?;
        if who.is_none() {
            req.caller_role = "unknown".into();
        }
        match s.create(&req, now) {
            Ok(c) => {
                if c.queued {
                    eprintln!("queued above a cap: {} (see rolekit desk list)", c.key);
                }
                println!("{}", c.key);
                Ok(0)
            }
            Err(r) => Ok(refusal(&r)),
        }
    })
}

fn item_json(i: &DeskItem) -> Value {
    let mut v = serde_json::to_value(i).unwrap_or(Value::Null);
    if let Some(o) = v.as_object_mut() {
        for k in TIME_KEYS {
            if let Some(t) = o.get(*k).and_then(Value::as_i64) {
                o.insert((*k).into(), json!(clock::rfc3339(t)));
            }
        }
    }
    v
}

fn list(home: &Path, rest: &[String]) -> Res<i32> {
    let scope = flag(rest, "--scope");
    let all = has(rest, "--all");
    with_desk(home, |s, conn| {
        // A session sees the desk of its own scope only (DSK-33).
        let own = std::env::var("ROLEKIT_SESSION")
            .ok()
            .filter(|v| !v.is_empty());
        let fixed = match own {
            Some(_) => caller(conn)?.map(|(_, sc)| sc),
            None => None,
        };
        let items: Vec<&DeskItem> = s
            .items
            .iter()
            .filter(|i| scope.is_none_or(|x| i.scope == x))
            .filter(|i| fixed.as_deref().is_none_or(|x| i.scope == x))
            .filter(|i| all || i.state.is_open())
            .collect();
        if has(rest, "--json") {
            let v: Vec<Value> = items.iter().map(|i| item_json(i)).collect();
            println!("{}", json!({ "items": v }));
        } else {
            for i in items {
                let q = if i.queued { " queued" } else { "" };
                println!("{}\t{:?}{q}\t{}\t{}", i.key, i.state, i.project, i.title);
            }
        }
        Ok(0)
    })
}

fn close(home: &Path, rest: &[String]) -> Res<i32> {
    let (Some(key), Some(outcome)) = (flag(rest, "--key"), flag(rest, "--outcome")) else {
        return fail(
            USAGE,
            "usage: rolekit desk close --key KEY --outcome TEXT [--auto]",
        );
    };
    let by_owner = !has(rest, "--auto") && std::env::var("ROLEKIT_SESSION").is_err();
    let now = clock::now_secs()?;
    with_desk(home, |s, _| {
        if s.close(key, by_owner, outcome, now) {
            Ok(0)
        } else {
            Ok(refusal(&Refusal::new(
                "DSK-11",
                format!("no open desk item {key}"),
            )))
        }
    })
}

fn mark(home: &Path, kind: &str, rest: &[String]) -> Res<i32> {
    let (Some(scope), Some(reason)) = (flag(rest, "--scope"), flag(rest, "--reason")) else {
        return fail(
            USAGE,
            format!("usage: rolekit desk record-{kind} --scope S --reason R"),
        );
    };
    let now = clock::now_secs()?;
    with_desk(home, |s, conn| {
        conn.execute(
            "INSERT INTO desk_marks (scope, kind, reason, at) VALUES (?1,?2,?3,?4)",
            params![scope, kind, reason, now],
        )
        .map_err(db_fail)?;
        s.log("desk_mark", scope, &format!("{kind}: {reason}"), now);
        Ok(0)
    })
}

fn events(home: &Path, rest: &[String]) -> Res<i32> {
    let conn = crate::db::open(home)?;
    let kind = flag(rest, "--kind");
    let mut st = conn
        .prepare("SELECT id, scope, kind, subject, detail_json, created_at FROM events ORDER BY id")
        .map_err(db_fail)?;
    let rows: Vec<Value> = st
        .query_map([], |r| {
            Ok(json!({
                "id": r.get::<_, i64>(0)?, "scope": r.get::<_, String>(1)?, "kind": r.get::<_, String>(2)?,
                "subject": r.get::<_, String>(3)?, "detail": r.get::<_, String>(4)?, "created_at": r.get::<_, String>(5)?,
            }))
        })
        .map_err(db_fail)?
        .filter_map(Result::ok)
        .filter(|v| kind.is_none_or(|k| v["kind"] == k))
        .collect();
    if has(rest, "--json") {
        println!("{}", Value::Array(rows));
    } else {
        for v in rows {
            println!("{} {} {} {}", v["id"], v["scope"], v["kind"], v["detail"]);
        }
    }
    Ok(0)
}

/// `Some` for the commands of this module.
pub fn dispatch(cmd: &str, rest: &[String], home: &Path) -> Option<Res<i32>> {
    let sub = rest.first().map(String::as_str);
    let args = rest.get(1..).unwrap_or(&[]);
    match (cmd, sub) {
        ("events", _) => Some(events(home, rest)),
        ("desk", Some("create")) => Some(create(home, args)),
        ("desk", Some("list")) => Some(list(home, args)),
        ("desk", Some("close")) => Some(close(home, args)),
        ("desk", Some("record-defect")) => Some(mark(home, "defect", args)),
        ("desk", Some("record-miss")) => Some(mark(home, "miss", args)),
        _ => None,
    }
}

/// The monitor tick: expire (DSK-39) and release queued desk items.
pub fn tick(home: &Path, now: i64) -> Res<Vec<String>> {
    if !home.join(crate::db::DB_FILE).exists() {
        return Ok(vec![]);
    }
    with_desk(home, |s, _| {
        let mut lines: Vec<String> = expiry::expire(s, now, DEFAULT_TTL_SECS)
            .into_iter()
            .map(|k| format!("EXPIRED {k}"))
            .collect();
        lines.extend(
            super::caps::promote_queued(s, now)
                .into_iter()
                .map(|k| format!("RELEASED {k}")),
        );
        Ok(lines)
    })
}

/// A spawn that adds work: `Some(line)` when the desk refuses it (DSK-7, DSK-10).
pub fn spawn_gate(home: &Path, scope: Option<&str>, now: i64) -> Res<Option<String>> {
    if !home.join(crate::db::DB_FILE).exists() {
        return Ok(None);
    }
    with_desk(home, |s, _| {
        Ok(match super::caps::spawn_gate(s, scope, now) {
            Ok(()) => None,
            Err(r) => {
                s.log("refused", scope.unwrap_or("default"), &r.to_string(), now);
                Some(format!("refused {r}"))
            }
        })
    })
}

/// The desk counters of `rolekit status` and the computed `inflow_ceiling` (DSK-9, DSK-14).
pub fn status_parts(home: &Path, now: i64) -> Res<(Counters, DeskStat, u32)> {
    let conn = crate::db::open(home)?;
    crate::db::migrate(&conn)?;
    let s = load(&conn, home)?;
    let mut c = Counters::compute(&s, &s.reg, now);
    let marks = |kind: &str| -> Res<usize> {
        conn.query_row(
            "SELECT COUNT(*) FROM desk_marks WHERE kind = ?1",
            [kind],
            |r| r.get::<_, i64>(0),
        )
        .map(|n| n as usize)
        .map_err(db_fail)
    };
    c.defects += marks("defect")?;
    c.misses += marks("miss")?;
    let open: Vec<&DeskItem> = s.items.iter().filter(|i| i.state.is_open()).collect();
    let stat = DeskStat {
        open: open.len(),
        oldest_age_secs: open
            .iter()
            .map(|i| (now - i.created_at).max(0) as u64)
            .max(),
        overdue: open
            .iter()
            .filter(|i| i.due_at.is_some_and(|d| d < now))
            .count(),
    };
    Ok((c, stat, s.caps.inflow_ceiling()))
}
