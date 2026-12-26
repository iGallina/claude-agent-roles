//! Origins and approvals (ORG-1 to ORG-6) and the store side of the door (DOOR-4, DOOR-6, DOOR-8,
//! DOOR-11). An origin is the owner's words with `who`, `at`, `source`. Code stamps it on a row, copies it
//! down the lineage and never lets a session pass one. An approval binds an origin to the hash of
//! the exact payload of an ask. Rows hold hashes and paths, never payload text (STO-4).
use crate::clock;
use crate::error::{ERR, Fail, Res};
use crate::ledger::caller::Caller;
use crate::ledger::verbs::{self, Msg, NewMsg, close_outcome, enqueue};
use crate::ledger::{Ledger, db, refuse};
use rolekit_door::Origin;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::Path;

/// DOOR-12: the second line of every `WAIT`.
pub const CONTINUE_LINE: &str =
    "Record a state from which you can continue, then take other work until the answer arrives.";

/// DOOR-8: seconds a `WAIT` row may rest before `tick` routes it to the parent.
pub const WAIT_ROUTE_AFTER: i64 = 15 * 60;

fn io(what: &str, e: std::io::Error) -> Fail {
    Fail {
        code: ERR,
        msg: format!("{what}: {e}"),
    }
}

/// Reads an origin file `{who, at, verbatim, source}` and returns its canonical JSON text.
pub fn read_origin(path: &str) -> Res<String> {
    let text = std::fs::read_to_string(path).map_err(|e| io(path, e))?;
    let v: Value = serde_json::from_str(&text)
        .map_err(|e| refuse("ORG-1", format!("origin file is not JSON: {e}")))?;
    let field = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or("");
    Origin::new(
        field("who"),
        field("at"),
        field("verbatim"),
        field("source"),
    )
    .map_err(|e| refuse("ORG-1", format!("origin file: {e:?}")))?;
    Ok(json!({"who": field("who"), "at": field("at"), "verbatim": field("verbatim"), "source": field("source")}).to_string())
}

/// Stamps the origin on a row that has none. A row that already has a different origin is refused
/// (ORG-1): an origin never changes after its creation.
pub fn stamp(conn: &Connection, id: i64, origin: &str) -> Res<()> {
    let cur: Option<String> = conn
        .query_row("SELECT origin FROM messages WHERE id = ?1", [id], |r| {
            r.get(0)
        })
        .map_err(db)?;
    match cur {
        Some(c) if c != origin => Err(refuse(
            "ORG-1",
            format!("row {id} has an origin; it never changes"),
        )),
        Some(_) => Ok(()),
        None => conn
            .execute(
                "UPDATE messages SET origin = ?2 WHERE id = ?1",
                params![id, origin],
            )
            .map(|_| ())
            .map_err(db),
    }
}

fn sha_file(path: &str) -> Res<String> {
    let bytes = std::fs::read(path).map_err(|e| io(path, e))?;
    Ok(Sha256::digest(&bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

/// Writes `<home>/briefs/<hash>.md` with the verbatim origin block prepended, unless `path` is
/// already under `<home>/briefs` (F-26). Returns the path to use.
fn write_origin_brief(home: &Path, path: &str, origin: &str) -> Res<String> {
    let dir = home.join("briefs");
    if Path::new(path).starts_with(&dir) {
        return Ok(path.to_string());
    }
    let o: Value = serde_json::from_str(origin).unwrap_or(Value::Null);
    let s = |k: &str| o.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    let mut body = format!(
        "# Origin (stamped by code, verbatim)\nwho: {}\nat: {}\nsource: {}\n\n```text\n{}\n```\n\n# Task (written by the sender)\n\n",
        s("who"),
        s("at"),
        s("source"),
        s("verbatim")
    )
    .into_bytes();
    body.extend(std::fs::read(path).map_err(|e| io(path, e))?);
    let name: String = Sha256::digest(&body)
        .iter()
        .take(8)
        .map(|b| format!("{b:02x}"))
        .collect();
    std::fs::create_dir_all(&dir).map_err(|e| io("briefs", e))?;
    let dest = dir.join(format!("{name}.md"));
    std::fs::write(&dest, &body).map_err(|e| io("brief", e))?;
    Ok(dest.to_string_lossy().into_owned())
}

/// Writes `<home>/briefs/delegate-<hash>.md`: the sender's bytes, the command that acks row
/// `row_id`, and last the fixed report line (H-11, SPN-7). Without the ack, a rotation would send a
/// finished order again.
fn write_delegate_prompt(home: &Path, path: &str, row_id: i64) -> Res<String> {
    let line = crate::spawn::admit::FIXED_REPORT_LINE.as_bytes();
    let ack = format!("When the order is done, run:\nrolekit ack --id {row_id}\n");
    let mut body = std::fs::read(path).map_err(|e| io(path, e))?;
    if body.ends_with(line) {
        body.truncate(body.len() - line.len());
    }
    if !body.ends_with(b"\n") {
        body.push(b'\n');
    }
    if !body.ends_with(b"\n\n") {
        body.push(b'\n');
    }
    body.extend_from_slice(ack.as_bytes());
    body.push(b'\n');
    body.extend_from_slice(line);
    let dir = home.join("briefs");
    std::fs::create_dir_all(&dir).map_err(|e| io("briefs", e))?;
    let name: String = Sha256::digest(&body)
        .iter()
        .take(8)
        .map(|b| format!("{b:02x}"))
        .collect();
    let dest = dir.join(format!("delegate-{name}.md"));
    std::fs::write(&dest, &body).map_err(|e| io("delegate prompt", e))?;
    Ok(dest.to_string_lossy().into_owned())
}

/// Prepares the delegate brief file (verbatim origin + fixed report line) without touching the
/// store, so Phase 2 of `delegate` runs outside the write transaction.
pub fn prepare_delegate_brief(
    home: &Path,
    payload_path: &str,
    origin: Option<&str>,
    row_id: i64,
) -> Res<String> {
    let with_origin = match origin {
        Some(o) => write_origin_brief(home, payload_path, o)?,
        None => payload_path.to_string(),
    };
    write_delegate_prompt(home, &with_origin, row_id)
}

/// ORG-2: the brief of a child quotes the origin of its parent row verbatim. Code writes a new
/// file: an origin block that code owns, then the sender's payload bytes unchanged (ORG-6). The row
/// then points at the new file.
pub fn brief_with_origin(conn: &Connection, home: &Path, m: &Msg) -> Res<()> {
    let (Some(origin), Some(path)) = (&m.origin, &m.payload_path) else {
        return Ok(());
    };
    let dest = write_origin_brief(home, path, origin)?;
    if dest != *path {
        conn.execute(
            "UPDATE messages SET payload_path = ?2 WHERE id = ?1",
            params![m.id, dest],
        )
        .map_err(db)?;
    }
    Ok(())
}

/// H-11 (SPN-7): the prompt of a delegated child ends with the fixed report line. The line goes
/// into a code-owned prompt file, never into the payload or the origin brief, and the row points
/// at that file. The file name is the hash of the final bytes, so a repeat writes the same bytes
/// and cannot add the line twice.
pub fn delegate_prompt(conn: &Connection, home: &Path, m: &Msg) -> Res<()> {
    let Some(path) = &m.payload_path else {
        return Ok(());
    };
    let dest = write_delegate_prompt(home, path, m.id)?;
    conn.execute(
        "UPDATE messages SET payload_path = ?2 WHERE id = ?1",
        params![m.id, dest],
    )
    .map_err(db)?;
    Ok(())
}

/// After `ask`: keeps a copy of the options file as the payload of the row (the bytes that an
/// approval binds), records the door rule, and returns the extra lines of a `WAIT` (DOOR-12).
pub fn after_ask(
    conn: &Connection,
    home: &Path,
    m: &Msg,
    rule: &str,
    topic: Option<&str>,
    options_path: &str,
) -> Res<Vec<String>> {
    let dir = home.join("payloads");
    std::fs::create_dir_all(&dir).map_err(|e| io("payloads", e))?;
    let dest = dir.join(format!("ask-{}.json", m.id));
    // N-06: a repeat `ask` with the same idempotency key returns the first row; the bytes that an
    // approval binds stay the bytes of the first call.
    if !dest.exists() {
        std::fs::copy(options_path, &dest).map_err(|e| io(options_path, e))?;
    }
    let dest = dest.to_string_lossy().to_string();
    let hash = sha_file(&dest)?;
    conn.execute(
        "UPDATE messages SET payload_path = ?2 WHERE id = ?1",
        params![m.id, dest],
    )
    .map_err(db)?;
    conn.execute(
        "INSERT OR IGNORE INTO door_asks (ask_id, rule, topic, payload_sha256) VALUES (?1,?2,?3,?4)",
        params![m.id, rule, topic, hash],
    )
    .map_err(db)?;
    // G-04: on a repeat idempotency key, print the rule stored on the original ask.
    let stored_rule: String = conn
        .query_row(
            "SELECT rule FROM door_asks WHERE ask_id = ?1",
            [m.id],
            |r| r.get(0),
        )
        .optional()
        .map_err(db)?
        .unwrap_or_else(|| rule.to_string());
    Ok(if m.door.as_deref() == Some("one-way") {
        vec![CONTINUE_LINE.into(), format!("rule {stored_rule}")]
    } else {
        vec![]
    })
}

/// `ASK-<id>` or `<id>`.
pub fn parse_key(key: &str) -> Res<i64> {
    key.trim_start_matches("ASK-").parse().map_err(|_| Fail {
        code: crate::error::USAGE,
        msg: format!("{key:?} is not an ASK-<id> key"),
    })
}

fn ask_row(l: &Ledger, key: &str, req: &str) -> Res<Msg> {
    let id = parse_key(key)?;
    match verbs::get(l, id)? {
        Some(m) if m.kind == "ask" => Ok(m),
        _ => Err(refuse(req, format!("no ask {key}"))),
    }
}

/// Operator `approval record --key ASK-<id> --origin <FILE>` (ORG-3, ORG-4): the owner's approval of
/// the exact payload. The approval is one row to the asker, so it is 1 hop from the operator.
pub fn approval_record(l: &Ledger, who: &Caller, key: &str, origin_path: &str) -> Res<Msg> {
    if matches!(who, Caller::Session(_)) {
        return Err(refuse(
            "ORG-1",
            "an approval is an operator record; no session verb takes an origin",
        ));
    }
    let ask = ask_row(l, key, "ORG-3")?;
    if ask.door.as_deref() != Some("one-way") {
        return Err(refuse(
            "ORG-3",
            format!("{key} is not a one-way ask: it needs no approval"),
        ));
    }
    let seen: bool = l
        .conn
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM approvals WHERE ask_id = ?1)",
            [ask.id],
            |r| r.get(0),
        )
        .map_err(db)?;
    if seen {
        return Err(refuse(
            "ORG-1",
            format!("{key} has an approval origin; it never changes"),
        ));
    }
    let origin = read_origin(origin_path)?;
    let source = serde_json::from_str::<Value>(&origin)
        .ok()
        .and_then(|v| v.get("source").and_then(Value::as_str).map(String::from))
        .unwrap_or_default();
    let bound: Option<String> = l
        .conn
        .query_row(
            "SELECT payload_sha256 FROM door_asks WHERE ask_id = ?1",
            [ask.id],
            |r| r.get(0),
        )
        .optional()
        .map_err(db)?;
    let path = ask.payload_path.clone().unwrap_or_default();
    if bound.is_none() || bound != sha_file(&path).ok() {
        return Err(refuse(
            "ORG-3",
            format!("the payload of {key} changed since the ask: no approval binds it"),
        ));
    }
    // One transaction: the answer row, the approval and the closed ask stand or fall together.
    l.conn.execute_batch("BEGIN IMMEDIATE").map_err(db)?;
    let out = record_rows(l, &ask, origin, &path, bound.unwrap_or_default(), source);
    l.conn
        .execute_batch(if out.is_ok() { "COMMIT" } else { "ROLLBACK" })
        .map_err(db)?;
    out
}

fn record_rows(
    l: &Ledger,
    ask: &Msg,
    origin: String,
    path: &str,
    bound: String,
    source: String,
) -> Res<Msg> {
    let m = enqueue(
        l,
        NewMsg {
            kind: "answer",
            from_role: "operator",
            to_role: Some(&ask.from_role),
            scope: &ask.scope,
            generation: 0,
            status: "queued",
            parent_id: Some(ask.id),
            origin: Some(origin),
            payload_path: Some(path),
            ..NewMsg::default()
        },
    )?;
    l.conn
        .execute(
            "INSERT INTO approvals (ask_id, message_id, payload_sha256, source_revision, created_at) VALUES (?1,?2,?3,?4,?5)",
            params![ask.id, m.id, bound, source, l.now_text()],
        )
        .map_err(db)?;
    close_outcome(l, ask.id, "operator", 0, &ask.scope)?;
    l.events
        .record("approval_recorded", &ask.scope, &format!("ASK-{}", ask.id));
    Ok(m)
}

/// `approval check --key ASK-<id>` (ORG-5): `Ok` only when an approval with the same payload hash
/// exists. The asker, who executes, calls it and needs no second approval.
pub fn approval_check(l: &Ledger, who: &Caller, key: &str) -> Res<()> {
    let ask = ask_row(l, key, "ORG-5")?;
    if let Caller::Session(lease) = who {
        if lease.role_key != ask.from_role {
            return Err(refuse(
                "ORG-5",
                format!(
                    "{key} belongs to {}, not to {}",
                    ask.from_role, lease.role_key
                ),
            ));
        }
        if lease.scope != ask.scope {
            return Err(refuse(
                "MSG-6",
                format!(
                    "{key} has scope {:?}, the caller {} has scope {:?}",
                    ask.scope, lease.role_key, lease.scope
                ),
            ));
        }
    }
    let bound: Option<String> = l
        .conn
        .query_row(
            "SELECT payload_sha256 FROM approvals WHERE ask_id = ?1",
            [ask.id],
            |r| r.get(0),
        )
        .optional()
        .map_err(db)?;
    let Some(bound) = bound else {
        return Err(refuse("ORG-5", format!("no approval origin for {key}")));
    };
    let now = sha_file(&ask.payload_path.unwrap_or_default()).ok();
    if now.as_deref() != Some(bound.as_str()) {
        return Err(refuse(
            "ORG-5",
            format!("the payload of {key} differs from the approved payload"),
        ));
    }
    Ok(())
}

/// Operator `door mark-reversible --key ASK-<id>` (DOOR-6): the `unknown` result was reversible.
pub fn mark_reversible(l: &Ledger, who: &Caller, key: &str) -> Res<()> {
    if matches!(who, Caller::Session(_)) {
        return Err(refuse("DOOR-6", "marking a door is an operator command"));
    }
    let ask = ask_row(l, key, "DOOR-6")?;
    let rule: Option<String> = l
        .conn
        .query_row(
            "SELECT rule FROM door_asks WHERE ask_id = ?1",
            [ask.id],
            |r| r.get(0),
        )
        .optional()
        .map_err(db)?;
    if rule.as_deref() != Some("unknown") {
        return Err(refuse("DOOR-6", format!("{key} has no `unknown` result")));
    }
    l.conn
        .execute(
            "INSERT OR IGNORE INTO door_marks (ask_id, marked_at) VALUES (?1, ?2)",
            params![ask.id, l.now_text()],
        )
        .map_err(db)?;
    l.events
        .record("door_marked", &ask.scope, &format!("{key} reversible"));
    Ok(())
}

/// The `false_one_way` counter (DOOR-6).
pub fn false_one_way(conn: &Connection) -> Res<i64> {
    conn.query_row("SELECT COUNT(*) FROM door_marks", [], |r| r.get(0))
        .map_err(db)
}

/// `rolekit decided` (DOOR-4, DOOR-11): each `decided` row with its undo, until `override_until`.
/// A session sees the rows of its own scope only (STO-2); the operator (`None`) sees all.
pub fn decided_lines(conn: &Connection, now: i64, scope: Option<&str>) -> Res<Vec<String>> {
    let mut st = conn
        .prepare("SELECT id, decided FROM messages WHERE kind = 'ask' AND decided IS NOT NULL AND (?1 IS NULL OR scope = ?1) ORDER BY id")
        .map_err(db)?;
    let rows: Vec<(i64, String)> = st
        .query_map([scope], |r| Ok((r.get(0)?, r.get(1)?)))
        .map_err(db)?
        .collect::<Result<_, _>>()
        .map_err(db)?;
    let mut out = vec![];
    for (id, text) in rows {
        let d: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        let s = |k: &str| d.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        if clock::parse_rfc3339(&s("override_until")).is_some_and(|t| t > now) {
            out.push(format!(
                "ASK-{id} {} undo: {} until {}",
                s("rule"),
                s("undo"),
                s("override_until")
            ));
        }
    }
    Ok(out)
}

/// DOOR-8: a `one-way` ask that has rested for `WAIT_ROUTE_AFTER` goes to the parent of its
/// `to_role` as one `escalate` row, with one alarm. The idempotency key makes a repeat tick quiet.
pub fn route_stale_waits(l: &Ledger) -> Res<Vec<String>> {
    let mut st = l
        .conn
        .prepare(
            "SELECT m.id, m.to_role, m.scope, m.payload_path, m.origin,
                    COALESCE((SELECT MAX(r.at) FROM message_records r WHERE r.message_id = m.id), m.created_at)
             FROM messages m
             WHERE m.kind = 'ask' AND m.door = 'one-way' AND m.status IN ('queued','delivered','acked') AND m.to_role IS NOT NULL
             ORDER BY m.id",
        )
        .map_err(db)?;
    type Wait = (i64, String, String, Option<String>, Option<String>, String);
    let waits: Vec<Wait> = st
        .query_map([], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
            ))
        })
        .map_err(db)?
        .collect::<Result<_, _>>()
        .map_err(db)?;
    let mut lines = vec![];
    for (id, to, scope, payload, origin, since) in waits {
        let rested = clock::parse_rfc3339(&since).is_some_and(|t| t + WAIT_ROUTE_AFTER <= l.now);
        if !rested {
            continue;
        }
        let Some(parent) = crate::ledger::parent_of(l, &to)? else {
            // DOOR-8: nobody to route to. One alarm for the ask, then quiet.
            let nokey = format!("route-no-parent:ASK-{id}");
            let seen: bool = l
                .conn
                .query_row(
                    "SELECT EXISTS (SELECT 1 FROM messages WHERE idempotency_key = ?1)",
                    [&nokey],
                    |r| r.get(0),
                )
                .map_err(db)?;
            if !seen {
                enqueue(
                    l,
                    NewMsg {
                        kind: "alarm",
                        from_role: &to,
                        to_role: None,
                        scope: &scope,
                        generation: 0,
                        status: "closed",
                        parent_id: Some(id),
                        idempotency_key: Some(&nokey),
                        ..NewMsg::default()
                    },
                )?;
                l.events.record(
                    "alarm_raised",
                    &scope,
                    &format!("wait-unanswered ASK-{id} no-parent"),
                );
                lines.push(format!("ALARM wait-unanswered ASK-{id} no parent for {to}"));
            }
            continue;
        };
        let key = format!("route:ASK-{id}");
        let seen: bool = l
            .conn
            .query_row(
                "SELECT EXISTS (SELECT 1 FROM messages WHERE idempotency_key = ?1)",
                [&key],
                |r| r.get(0),
            )
            .map_err(db)?;
        if seen {
            continue;
        }
        let generation = crate::leases::latest(l.conn, &to)?.map_or(0, |x| x.generation);
        enqueue(
            l,
            NewMsg {
                kind: "escalate",
                from_role: &to,
                to_role: Some(&parent),
                scope: &scope,
                generation,
                status: "queued",
                parent_id: Some(id),
                origin,
                payload_path: payload.as_deref(),
                idempotency_key: Some(&key),
                ..NewMsg::default()
            },
        )?;
        l.events
            .record("alarm_raised", &scope, &format!("wait-unanswered ASK-{id}"));
        lines.push(format!("ALARM wait-unanswered ASK-{id} routed to {parent}"));
    }
    Ok(lines)
}
