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
    // F-91: the roster (file or built-in preset) is the one source; there is no code default project.
    // A roster file is read for its `desk` key only (other keys belong to other readers); with no
    // file the built-in preset answers.
    let path = home.join("roster.json");
    let desk = match std::fs::read_to_string(&path) {
        Ok(text) => {
            let v: Value = serde_json::from_str(&text)
                .or_else(|e| fail(ERR, format!("{}: {e}", path.display())))?;
            // A10 (D6): an ephemeral role type never creates desk items; only the owner-facing
            // chain speaks to the owner.
            let creators = v["desk"]["creators"].as_array().into_iter().flatten();
            for name in creators.filter_map(Value::as_str) {
                if v["roles"][name]["kind"] == "ephemeral" {
                    return fail(
                        ERR,
                        format!(
                            "{}: desk.creators names `{name}`, an ephemeral role; valid: perennial roles only",
                            path.display()
                        ),
                    );
                }
            }
            match v.get("desk") {
                Some(d) => serde_json::from_value(d.clone())
                    .or_else(|e| fail(ERR, format!("{}: desk: {e}", path.display())))?,
                None => Default::default(),
            }
        }
        Err(_) => crate::state::Roster::load(home)?.desk.unwrap_or_default(),
    };
    let mut roster = DeskRoster {
        owner_role: desk.owner_role.unwrap_or_else(|| "cos".into()),
        desk_creators: desk.creators.unwrap_or_default().into_iter().collect(),
        projects: desk.projects.unwrap_or_default().into_iter().collect(),
    };
    roster.desk_creators.insert("operator".into());
    let mut caps = Caps::default();
    if let Some(c) = desk.caps {
        caps.per_role = c.per_role.unwrap_or(caps.per_role);
        caps.per_project = c.per_project.unwrap_or(caps.per_project);
        caps.burst = c.burst.unwrap_or(caps.burst);
        caps.burst_window_secs = c.burst_window_secs.unwrap_or(caps.burst_window_secs);
        caps.owner_throughput_per_day = c
            .owner_throughput_per_day
            .unwrap_or(caps.owner_throughput_per_day);
        caps.owner_share = c
            .owner_share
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
        s.items.push(with_text(home, &item)?);
    }
    Ok(s)
}

fn scope_store(home: &Path, scope: &str) -> Res<crate::desk_executor::boundary::ScopedStore> {
    use crate::desk_executor::boundary::{Scope, ScopedStore};
    ScopedStore::open(home, Scope::new(scope)?)
}

fn json_of(i: &DeskItem) -> String {
    serde_json::to_string(i).unwrap_or_default()
}

/// A pointer `put_text` made: `@payload:<64 hex>.json`.
fn is_pointer(title: &str) -> bool {
    title
        .strip_prefix("@payload:")
        .and_then(|n| n.strip_suffix(".json"))
        .is_some_and(|hex| hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// DSK-31 (F-95): the row of the aggregate store holds a pointer in place of every client text of
/// the item (title, description, notes, option labels, labels, links, outcome); the texts live in
/// a private file of the scope. An item is always sealed: a title that starts with `@payload:`
/// is client text like any other.
fn scoped(home: &Path, i: &DeskItem) -> Res<DeskItem> {
    fn json<T: serde::Serialize>(v: &T) -> String {
        serde_json::to_string(v).unwrap_or_default()
    }
    let labels: Vec<&str> = i.options.iter().map(|o| o.label.as_str()).collect();
    let bundle = [
        i.title.clone(),
        i.description.clone(),
        i.notes.clone(),
        json(&i.labels),
        json(&i.links),
        json(&labels),
        json(&i.outcome),
    ];
    let refs: Vec<&str> = bundle.iter().map(String::as_str).collect();
    let pointer = scope_store(home, &i.scope)?.put_text(&refs)?;
    let mut options = i.options.clone();
    for o in &mut options {
        o.label.clear();
    }
    Ok(DeskItem {
        title: pointer,
        description: String::new(),
        notes: String::new(),
        labels: Vec::new(),
        links: Vec::new(),
        options,
        outcome: None,
        ..i.clone()
    })
}

/// The client text of a stored item, read back through its scope (DSK-31).
fn with_text(home: &Path, i: &DeskItem) -> Res<DeskItem> {
    if !is_pointer(&i.title) {
        return Ok(i.clone());
    }
    // A pointer names its content by hash: a cached read never goes stale.
    thread_local! {
        static TEXTS: std::cell::RefCell<std::collections::HashMap<(String, String), Vec<String>>> =
            std::cell::RefCell::new(std::collections::HashMap::new());
    }
    let cache_key = (home.display().to_string() + "/" + &i.scope, i.title.clone());
    let cached = TEXTS.with(|c| c.borrow().get(&cache_key).cloned());
    let t = match cached {
        Some(t) => t,
        None => {
            let t = scope_store(home, &i.scope)?.get_text(&i.title)?;
            TEXTS.with(|c| c.borrow_mut().insert(cache_key, t.clone()));
            t
        }
    };
    let at = |n: usize| t.get(n).cloned().unwrap_or_default();
    let mut out = i.clone();
    out.title = at(0);
    out.description = at(1);
    out.notes = at(2);
    if t.len() >= 7 {
        out.labels = serde_json::from_str(&at(3)).unwrap_or_default();
        out.links = serde_json::from_str(&at(4)).unwrap_or_default();
        let labels: Vec<String> = serde_json::from_str(&at(5)).unwrap_or_default();
        for (o, l) in out.options.iter_mut().zip(labels) {
            o.label = l;
        }
        if let Ok(Some(o)) = serde_json::from_str::<Option<String>>(&at(6)) {
            out.outcome = Some(o);
        }
    }
    Ok(out)
}

/// `detail_json` of a desk event: the text, plus the requirement id that a refusal names.
fn event_detail(detail: &str) -> String {
    let id = detail.split(':').next().unwrap_or("");
    let named = id.len() <= 8
        && id.contains('-')
        && id
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'-');
    match named {
        true => json!({"detail": detail, "requirement": id}).to_string(),
        false => json!({"detail": detail}).to_string(),
    }
}

/// Writes the items back and appends the events that the command raised (STO-3).
fn save(
    conn: &Connection,
    home: &Path,
    s: &DeskStore,
    before: &std::collections::HashMap<String, String>,
) -> Res<()> {
    for i in &s.items {
        // An item that the command did not change keeps its stored row (and costs no file write).
        if before.get(&i.key).is_some_and(|b| *b == json_of(i)) {
            continue;
        }
        let data =
            serde_json::to_string(&scoped(home, i)?).or_else(|e| fail(ERR, e.to_string()))?;
        conn.execute(
            "INSERT INTO desk_items (key, scope, dedupe_key, state, data) VALUES (?1,?2,?3,?4,?5)
             ON CONFLICT(key) DO UPDATE SET state = ?4, data = ?5 WHERE desk_items.scope = ?2",
            params![i.key, i.scope, i.dedupe_key, format!("{:?}", i.state), data],
        )
        .map_err(db_fail)?;
    }
    for e in &s.events {
        conn.execute(
            "INSERT INTO events (scope, kind, subject, detail_json, created_at) VALUES (?1,?2,?3,?4,?5)",
            params![e.scope, e.kind, e.subject, event_detail(&e.detail), clock::rfc3339(e.at)],
        )
        .map_err(db_fail)?;
    }
    Ok(())
}

thread_local! {
    /// The drill `desk-flood` runs 1 000 creates through this module and keeps their output off the terminal.
    static QUIET: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Runs `f` with the create output of this thread muted (the drill reads the store instead).
pub(super) fn quiet<T>(f: impl FnOnce() -> T) -> T {
    let before = QUIET.replace(true);
    let out = f();
    QUIET.set(before);
    out
}

fn muted() -> bool {
    QUIET.get()
}

/// Runs `f` on the loaded desk inside one write transaction; commits whatever `f` returns.
pub(super) fn with_desk<T>(
    home: &Path,
    f: impl FnOnce(&mut DeskStore, &Connection) -> Res<T>,
) -> Res<T> {
    let conn = crate::db::open(home)?;
    crate::db::migrate(&conn)?;
    conn.execute_batch("BEGIN IMMEDIATE").map_err(db_fail)?;
    let run = (|| {
        let mut s = load(&conn, home)?;
        let before: std::collections::HashMap<String, String> = s
            .items
            .iter()
            .map(|i| (i.key.clone(), json_of(i)))
            .collect();
        let out = f(&mut s, &conn)?;
        save(&conn, home, &s, &before)?;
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
    if !muted() {
        eprintln!("refused {r}");
    }
    Refusal::EXIT
}

/// The caller: `None` for the operator (no `ROLEKIT_SESSION`), else the role key and scope of the
/// active lease. A session with no active lease is refused (exit 2), never widened (F-88).
fn caller(conn: &Connection) -> Res<Option<(String, String)>> {
    use crate::ledger::caller::{Caller, from_env};
    Ok(match from_env(conn)? {
        Caller::Operator => None,
        Caller::Session(l) => Some((l.role_key, l.scope)),
    })
}

/// F-01 stance (Q1 open): a command for the operator only refuses any set `ROLEKIT_SESSION`.
fn operator_only(verb: &str) -> Res<()> {
    if std::env::var("ROLEKIT_SESSION").is_ok_and(|s| !s.is_empty()) {
        return Err(crate::ledger::refuse(
            "GEN-6",
            format!(
                "`{verb}` is an operator verb and the caller is a session. Valid: rolekit desk {verb} (the operator runs it, with no session)"
            ),
        ));
    }
    Ok(())
}

/// True when `proof` is the id of an `events` row that records an `owner-fact` lookup for
/// `subject` in `scope` (DSK-13, F-89). `rolekit desk record-lookup` writes that row.
fn lookup_recorded(conn: &Connection, scope: &str, subject: &str, proof: &str) -> Res<bool> {
    let Ok(id) = proof.parse::<i64>() else {
        return Ok(false);
    };
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM events WHERE id=?1 AND scope=?2 AND kind='desk_lookup' AND subject=?3)",
        params![id, scope, subject],
        |r| r.get(0),
    )
    .map_err(db_fail)
}

/// DSK-2: a trigger is a recorded `ask` or `escalate` row of the ledger in the same scope; the
/// waiter is live when its role key holds an active lease. The caller asserts neither (F-89).
fn trigger_recorded(conn: &Connection, scope: &str, id: &str, waiter: &str) -> Res<(bool, bool)> {
    let recorded = match id.parse::<i64>() {
        Ok(n) => conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM messages WHERE id=?1 AND scope=?2 AND kind IN ('ask','escalate'))",
                params![n, scope],
                |r| r.get(0),
            )
            .map_err(db_fail)?,
        Err(_) => false,
    };
    let live = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM leases WHERE role_key=?1 AND scope=?2 AND state='active')",
            params![waiter, scope],
            |r| r.get(0),
        )
        .map_err(db_fail)?;
    Ok((recorded, live))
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
    let options: Vec<AskOption> = options
        .into_iter()
        .map(|o| AskOption {
            effect: super::filter::effector_id(&o.effect),
            ..o
        })
        .collect();
    let recommended = p.get("recommended").and_then(Value::as_u64).unwrap_or(0) as usize;
    // DOOR-2: the door of the recommended option; no such option is `unknown`, so `one-way`.
    let door = options
        .get(recommended)
        .map_or(Door::OneWay, |o| super::filter::door_of(&o.effect));
    // F-89: code derives `filter_evidence` and `kind` from the registry record. A supplied value
    // that disagrees is refused (DSK-34).
    let evidence_ref = opt("evidence_ref");
    let evidence = evidence_ref
        .as_deref()
        .and_then(|r| super::filter::Registry::default().evidence_of(r));
    let kind = if evidence == Some(Evidence::Hands) {
        Kind::Hands
    } else {
        Kind::Decision
    };
    let mut supplied: Vec<String> = supplied;
    let named = match evidence {
        Some(Evidence::Hands) => "hands",
        Some(Evidence::OwnerOnly) => "owner-only",
        None => "",
    };
    let claimed = match text(p, "filter_evidence").as_str() {
        "hands" => Some(Evidence::Hands),
        "owner-only" => Some(Evidence::OwnerOnly),
        _ => None,
    };
    // A record outside the registry keeps the claim, so the filter names the rule it breaks
    // (DSK-12, DSK-13); a record that backs another kind is a code field the caller filled.
    let evidence = evidence.or(claimed);
    if p.get("filter_evidence").is_some()
        && !named.is_empty()
        && text(p, "filter_evidence") != named
    {
        supplied.push("filter_evidence".into());
    }
    let kind_name = if kind == Kind::Hands {
        "hands"
    } else {
        "decision"
    };
    // A hands claim that names no registered step keeps its own refusal (DSK-12).
    if p.get("kind").is_some() && text(p, "kind") != kind_name && claimed != Some(Evidence::Hands) {
        supplied.push("kind".into());
    }
    let trigger = p.get("trigger").map(|t| Trigger {
        id: match t.get("id") {
            Some(Value::Number(n)) => n.to_string(),
            _ => text(t, "id"),
        },
        recorded: false,
        live_waiter: false,
    });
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
        recommended,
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
        evidence_ref,
        lookup_ran: false,
        expires_at: time(p, "expires_at")?,
        money: p.get("has_money").and_then(Value::as_bool).unwrap_or(false),
        waiter: opt("waiter"),
    })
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
    create_value(home, &p)
}

/// The policy version that a create records for the executor check (DSK-21).
pub const POLICY_VERSION: &str = "v1";

/// `desk create` of one parsed payload; `desk check-turn` converts a structured ask with it.
pub fn create_value(home: &Path, p: &Value) -> Res<i32> {
    create_as(home, p, None)
}

/// `create_value` for a caller the drill names (`Some((role, scope))`; the inner `None` is the
/// operator). `None` reads the caller from `ROLEKIT_SESSION`, as the command does.
pub(super) fn create_as(
    home: &Path,
    p: &Value,
    forced: Option<Option<(String, String)>>,
) -> Res<i32> {
    let p = p.clone();
    let now = clock::now_secs()?;
    with_desk(home, |s, conn| {
        let who = match forced {
            Some(who) => who,
            None => caller(conn)?,
        };
        let role = who.as_ref().map_or("operator", |(r, _)| r.as_str());
        let mut req = parse_request(&p, role)?;
        // F-86: a session creates in the scope of its lease; the payload cannot move it.
        if let Some((_, lease_scope)) = &who {
            if !req.scope.is_empty() && &req.scope != lease_scope {
                let r = Refusal::new(
                    "DSK-33",
                    format!(
                        "payload scope `{}` is not the scope `{lease_scope}` of the lease; valid command: drop `scope` from the payload",
                        req.scope
                    ),
                );
                s.log_on(
                    "refused",
                    lease_scope,
                    role,
                    &format!("{r} (caller {role})"),
                    now,
                );
                return Ok(refusal(&r));
            }
            req.scope = lease_scope.clone();
        }
        // F-107: a refusal with no scope still writes its `events` row.
        let log_scope = if req.scope.is_empty() {
            "default".to_string()
        } else {
            req.scope.clone()
        };
        // F-100: the waiter is a role key; a session id is refused (VRB-3). The refusal keeps its
        // `events` row, so it returns exit 2 inside the committed transaction.
        if let Some(Err(e)) = req.waiter.as_deref().map(crate::ledger::addr::parse) {
            s.log_on("refused", &log_scope, role, &e.msg, now);
            if !muted() {
                // `key::parse` already prefixes its message with `refused`; the addr errors do not.
                let msg = e.msg.strip_prefix("refused ").unwrap_or(e.msg.as_str());
                eprintln!("refused {msg}");
            }
            return Ok(e.code);
        }
        // F-89b (KEY-4, DSK-33): a waiter named in the payload is a role type of the roster and
        // holds no active lease in another scope, with or without a trigger.
        if let Some(w) = req.waiter.as_deref().filter(|w| *w != role) {
            let known = crate::state::Roster::load(home)?
                .roles
                .contains_key(crate::ledger::addr::role_type(w));
            let elsewhere: bool = conn
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM leases WHERE role_key=?1 AND scope<>?2 AND state='active')",
                    params![w, req.scope],
                    |r| r.get(0),
                )
                .map_err(db_fail)?;
            let why = if !known {
                Some((
                    "KEY-4",
                    format!(
                        "waiter `{w}` is a role type the roster does not declare; valid command: name a role of roster.json"
                    ),
                ))
            } else if elsewhere {
                Some((
                    "DSK-33",
                    format!(
                        "waiter `{w}` belongs to another scope than `{}`; valid command: name a role key of this scope",
                        req.scope
                    ),
                ))
            } else {
                None
            };
            if let Some((id, msg)) = why {
                let r = Refusal::new(id, msg);
                s.log_on(
                    "refused",
                    &log_scope,
                    role,
                    &format!("{r} (caller {role})"),
                    now,
                );
                return Ok(refusal(&r));
            }
        }
        let waiter = req.waiter.clone().unwrap_or_else(|| role.to_string());
        if let Some(t) = req.trigger.as_mut() {
            (t.recorded, t.live_waiter) = trigger_recorded(conn, &req.scope, &t.id, &waiter)?;
        }
        req.lookup_ran =
            lookup_recorded(conn, &req.scope, &req.subject, &text(&p, "lookup_proof"))?;
        if req.scope.is_empty() {
            let r = Refusal::new(
                "STO-2",
                "scope is empty; valid command: rolekit desk create --payload FILE with `scope`",
            );
            s.log_on(
                "refused",
                &log_scope,
                role,
                &format!("{r} (caller {role})"),
                now,
            );
            return Ok(refusal(&r));
        }
        // F-92, DSK-24: `depends_on` names desk items of the same scope; code checks each one.
        let deps: Vec<String> = p
            .get("depends_on")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default();
        if let Some(d) = deps
            .iter()
            .find(|d| !s.items.iter().any(|i| &i.key == *d && i.scope == req.scope))
        {
            let r = Refusal::new(
                "DSK-24",
                format!(
                    "`depends_on` names {d}, no desk item of scope {}; valid command: rolekit desk list --all",
                    req.scope
                ),
            );
            s.log_on(
                "refused",
                &req.scope,
                role,
                &format!("{r} (caller {role})"),
                now,
            );
            return Ok(refusal(&r));
        }
        match s.create(&req, now) {
            Ok(c) => {
                for d in &deps {
                    crate::desk_executor::add_dependency(conn, &req.scope, d, &c.key)?;
                }
                if !c.attached {
                    // F-92: the executor reads the job and the source revision of the item.
                    conn.execute(
                        "INSERT OR IGNORE INTO desk_jobs (scope, key, project, decision_class) VALUES (?1,?2,?3,?4)",
                        params![req.scope, c.key, req.project, req.decision_kind],
                    )
                    .map_err(db_fail)?;
                    crate::desk_executor::set_source(
                        conn,
                        &req.scope,
                        &c.key,
                        &req.source_revision,
                        POLICY_VERSION,
                    )?;
                }
                if !muted() {
                    if c.queued {
                        eprintln!("queued above a cap: {} (see rolekit desk list)", c.key);
                    }
                    println!("{}", c.key);
                }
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
        // DSK-33: a session sees the desk of its own scope only; no lease is a refusal (F-88).
        let fixed = caller(conn)?.map(|(_, sc)| sc);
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
            for i in &items {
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
    operator_only("close")?;
    let by_owner = !has(rest, "--auto");
    let now = clock::now_secs()?;
    with_desk(home, |s, conn| {
        let Some(item) = s.get(key).filter(|i| i.state.is_open()).cloned() else {
            return Ok(refusal(&Refusal::new(
                "DSK-11",
                format!("no open desk item {key}; valid command: rolekit desk list"),
            )));
        };
        // DSK-24 (F-94): a frozen item stays open until its recovery item is closed.
        if crate::desk_executor::is_frozen(conn, &item.scope, key)? {
            return Ok(refusal(&Refusal::new(
                "DSK-24",
                format!(
                    "{key} is frozen by a failed inverse; valid command: rolekit desk close --key {} --outcome TEXT",
                    crate::desk_executor::recovery_for(conn, &item.scope, key)?
                ),
            )));
        }
        s.close(key, by_owner, outcome, now);
        // Closing the recovery item ends the freeze of the failed item and its dependents.
        crate::desk_executor::end_recovery(conn, &item.scope, key)?;
        // F-87: the close reaches each waiter once, through the desk inbox (DSK-27, DSK-38).
        crate::desk_executor::chat::notify_waiters(conn, &item.scope, key, &item.waiters, outcome)?;
        Ok(0)
    })
}

fn mark(home: &Path, kind: &str, rest: &[String]) -> Res<i32> {
    let (Some(scope), Some(reason)) = (flag(rest, "--scope"), flag(rest, "--reason")) else {
        return fail(
            USAGE,
            format!("usage: rolekit desk record-{kind} --scope S --reason R"),
        );
    };
    operator_only(&format!("record-{kind}"))?;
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

/// `rolekit desk record-lookup --subject S [--scope S]`: code records that the `owner-fact`
/// lookup ran and prints the `events` id that a create names as `lookup_proof` (DSK-13).
fn record_lookup(home: &Path, rest: &[String]) -> Res<i32> {
    let Some(subject) = flag(rest, "--subject") else {
        return fail(
            USAGE,
            "usage: rolekit desk record-lookup --subject S [--scope S]",
        );
    };
    // F-89a (D7): a session cannot write the lookup proof of its own item; the operator records it.
    operator_only("record-lookup")?;
    let now = clock::now_secs()?;
    with_desk(home, |_, conn| {
        let scope = match (caller(conn)?, flag(rest, "--scope")) {
            (Some((_, own)), Some(x)) if x != own => {
                return Err(crate::ledger::refuse(
                    "DSK-33",
                    format!(
                        "scope `{x}` is not the scope of the lease; valid command: drop --scope"
                    ),
                ));
            }
            (Some((_, own)), _) => own,
            (None, Some(x)) => x.to_string(),
            (None, None) => return fail(USAGE, "the operator names --scope"),
        };
        conn.execute(
            "INSERT INTO events (scope, kind, subject, detail_json, created_at) VALUES (?1,'desk_lookup',?2,'{}',?3)",
            params![scope, subject, clock::rfc3339(now)],
        )
        .map_err(db_fail)?;
        println!("{}", conn.last_insert_rowid());
        Ok(0)
    })
}

fn events(home: &Path, rest: &[String]) -> Res<i32> {
    let conn = crate::db::open(home)?;
    crate::db::migrate(&conn)?;
    // DSK-33: a session reads the rows of its own scope only (F-88).
    let own = caller(&conn)?.map(|(_, sc)| sc);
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
        .filter(|v| own.as_deref().is_none_or(|sc| v["scope"] == sc))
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
        ("desk", Some("record-lookup")) => Some(record_lookup(home, args)),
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
    .and_then(|mut lines| {
        lines.extend(audit_tick(home, now)?);
        Ok(lines)
    })
}

/// DSK-28, DSK-30 (F-103): each tick imports the `parent_answered` rows of the ledger and raises
/// one alarm, with one `events` row, for a role whose escalation rate fell below the threshold.
fn audit_tick(home: &Path, now: i64) -> Res<Vec<String>> {
    use crate::desk_executor::audit;
    let mut conn = crate::db::open(home)?;
    crate::db::migrate(&conn)?;
    let pairs: Vec<(String, String)> = {
        let mut st = conn
            .prepare(
                "SELECT DISTINCT scope, from_role FROM messages WHERE kind IN ('ask','escalate') ORDER BY 1, 2",
            )
            .map_err(db_fail)?;
        st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(db_fail)?
            .collect::<Result<_, _>>()
            .map_err(db_fail)?
    };
    let threshold = audit::threshold(home)?;
    let mut lines = Vec::new();
    let mut scopes: Vec<&String> = pairs.iter().map(|(s, _)| s).collect();
    scopes.dedup();
    for scope in scopes {
        audit::import_events(&mut conn, scope)?;
    }
    for (scope, role) in &pairs {
        if audit::check_ledger_rate(&conn, scope, role, now, threshold)? {
            conn.execute(
                "INSERT INTO events (scope, kind, subject, detail_json, created_at) VALUES (?1,'desk_alarm',?2,?3,?4)",
                params![scope, role, json!({"requirement": "DSK-30", "detail": "under-escalation"}).to_string(), clock::rfc3339(now)],
            )
            .map_err(db_fail)?;
            lines.push(format!("ALARM {role} under-escalation (DSK-30)"));
        }
    }
    Ok(lines)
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

/// DSK-9, DSK-14 (F-90): the owner saw these items. An item that passes the filter moves to the
/// owner queue; one that fails it still reached the owner and counts as a defect.
pub fn mark_reached(home: &Path, scope: &str, keys: &[String], now: i64) -> Res<()> {
    with_desk(home, |s, _| {
        let reg = s.reg.clone();
        for key in keys {
            let fresh = s.get(key).is_some_and(|i| {
                i.scope == scope && i.reached_owner_at.is_none() && i.state.is_open()
            });
            if fresh && s.send_to_owner(key, &reg, now).is_err() {
                s.force_reach(key, now);
            }
            if fresh {
                s.log_on("desk_reached_owner", scope, key, key, now);
            }
        }
        Ok(())
    })
}

/// `rolekit desk override --key KEY --answer TEXT`: the owner overrides a closed item (DSK-14,
/// DSK-23). The item counts as a miss when it closed without the owner; each waiter gets the new
/// answer once.
/// Marks a closed item as overridden by the owner (the DSK-14 miss) and nothing else: the caller
/// ran the inverse, queued the answer and wrote the event.
pub fn mark_override(home: &Path, key: &str, now: i64) -> Res<()> {
    with_desk(home, |s, _| {
        s.owner_override(key, now);
        Ok(())
    })
}

pub fn owner_override(home: &Path, key: &str, answer: &str, now: i64) -> Res<()> {
    with_desk(home, |s, conn| {
        let Some(item) = s.get(key).cloned() else {
            return Err(crate::ledger::refuse(
                "DSK-14",
                format!("no desk item {key}; valid command: rolekit desk list --all"),
            ));
        };
        if !s.owner_override(key, now) {
            return Err(crate::ledger::refuse(
                "DSK-14",
                format!("{key} is open; valid command: rolekit desk answer --key {key} --choice N"),
            ));
        }
        s.log_on("desk_override", &item.scope, key, key, now);
        for w in &item.waiters {
            crate::desk_executor::chat::add_waiter(conn, &item.scope, key, w).ok();
        }
        crate::desk_executor::chat::queue_answer(conn, &item.scope, key, answer, true)
    })
}
