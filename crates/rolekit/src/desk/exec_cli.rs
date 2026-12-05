//! CLI entry points for Desk advisor, executor, chat, audit, delivery and shadow.
use super::{
    Gate, Override, Registry, Request, advisor, audit, boundary, chat, refused, shadow, sql, view,
};
use crate::error::{ERR, Fail, NONE, Res, USAGE, fail};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use std::collections::BTreeMap;
use std::path::Path;

const DEFAULT_SCOPE: &str = "default";

pub fn dispatch(command: &str, args: &[String], home: &Path) -> Option<Res<()>> {
    let words: Vec<_> = args.iter().map(String::as_str).collect();
    match (command, words.as_slice()) {
        ("desk", [action @ ("advisor" | "shadow"), operation, rest @ ..]) => {
            Some(run(home, action, Some(operation), rest))
        }
        (
            "desk",
            [
                action @ ("exec" | "override" | "check-turn" | "answer" | "inbox" | "events"
                | "audit-sample" | "audit-escalation" | "view" | "render" | "deliver"
                | "probe-moot" | "resolve"),
                rest @ ..,
            ],
        ) => {
            let (operation, rest) = match rest {
                ["inspect", args @ ..] if *action == "exec" => (Some("inspect"), args),
                _ => (None, rest),
            };
            Some(run(home, action, operation, rest))
        }
        _ => None,
    }
}

struct Flags<'a>(BTreeMap<&'a str, &'a str>);

impl<'a> Flags<'a> {
    fn parse(mut args: &[&'a str]) -> Res<Self> {
        let mut flags = BTreeMap::new();
        while let Some((&name, rest)) = args.split_first() {
            if !name.starts_with("--") {
                return fail(
                    USAGE,
                    format!(
                        "usage: expected a --option, got `{name}`; valid command: rolekit --help"
                    ),
                );
            }
            let (value, tail) = match rest {
                [value, tail @ ..] if !value.starts_with("--") => (*value, tail),
                _ => ("", rest),
            };
            if flags.insert(name, value).is_some() {
                return fail(
                    USAGE,
                    format!("usage: duplicate Desk option {name}; valid command: rolekit --help"),
                );
            }
            args = tail;
        }
        Ok(Self(flags))
    }

    fn get(&self, name: &str) -> Option<&'a str> {
        self.0.get(name).copied().filter(|v| !v.is_empty())
    }

    fn need(&self, name: &str) -> Res<&'a str> {
        self.get(name).ok_or_else(|| {
            if matches!(name, "--idempotency-key" | "--template") {
                refused("DSK-20", format!("Desk requires {name}"), "rolekit --help")
            } else {
                Fail {
                    code: USAGE,
                    msg: format!("usage: Desk requires {name}; valid command: rolekit --help"),
                }
            }
        })
    }

    fn has(&self, name: &str) -> bool {
        self.0.contains_key(name)
    }

    fn only(&self, names: &[&str]) -> Res<()> {
        if let Some(name) = self
            .0
            .keys()
            .find(|name| **name != "--scope" && !names.contains(name))
        {
            return fail(
                USAGE,
                format!("usage: unexpected Desk option {name}; valid command: rolekit --help"),
            );
        }
        Ok(())
    }
}

fn error(code: i32, msg: impl ToString) -> Fail {
    Fail {
        code,
        msg: msg.to_string(),
    }
}

fn output(value: &impl Serialize) -> Res<()> {
    println!(
        "{}",
        serde_json::to_string(value).map_err(|e| error(ERR, e))?
    );
    Ok(())
}

fn run(home: &Path, action: &str, operation: Option<&str>, args: &[&str]) -> Res<()> {
    let flags = Flags::parse(args)?;
    let session = match std::env::var("ROLEKIT_SESSION") {
        Ok(session) => Some(session),
        Err(std::env::VarError::NotPresent) => None,
        Err(_) => {
            return Err(refused(
                "LSE-3",
                "Desk reader needs an active lease",
                "rolekit desk view --scope <scope> (operator)",
            ));
        }
    };
    let requested = flags
        .get("--scope")
        .or_else(|| session.is_none().then_some(DEFAULT_SCOPE));
    let scope = boundary::reader_scope(home, session.as_deref(), requested)?;
    if session.is_some() && !matches!(action, "view" | "render" | "check-turn" | "inbox") {
        return Err(refused(
            "GEN-6",
            format!("`desk {action}` requires the operator"),
            "rolekit desk view",
        ));
    }
    let store = boundary::ScopedStore::open(home, scope)?;
    let scope = store.scope();
    let mut db = store.connect()?;
    let now = crate::clock::now_secs()?;
    match action {
        "advisor" => advisor_command(home, &mut db, scope, operation.unwrap_or_default(), &flags),
        "exec" => execute_command(home, &mut db, scope, operation, &flags),
        "override" => override_command(home, &mut db, scope, &flags, now),
        "check-turn" => {
            flags.only(&["--payload"])?;
            let path = flags.need("--payload")?;
            let payload = std::fs::read_to_string(path).map_err(|e| error(ERR, e))?;
            // DSK-26 (F-101): a structured ask becomes a desk create under the standard rules; a
            // free-text question to the owner is refused; any other turn passes.
            if let Ok(ask) = serde_json::from_str::<serde_json::Value>(&payload)
                && ask.is_object()
            {
                let code = crate::desk::cli::create_value(home, &ask)?;
                return if code == 0 {
                    Ok(())
                } else {
                    Err(error(code, "DSK-26: the structured ask was refused"))
                };
            }
            check_turn_text(&payload)?;
            Ok(())
        }
        "answer" => {
            flags.only(&["--key", "--choice", "--from-session"])?;
            // F-102: the operator relays an answer that the owner gave inside a session. The id
            // is checked and not stored (STO-5); the answer reaches each waiter as a ledger row.
            // The relayed session must hold an active lease of this scope (KEY-4).
            let holds_lease = |id: &str| -> Res<bool> {
                sql(db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM leases WHERE holder_session_id=?1 AND scope=?2 AND state='active')",
                    params![id, scope],
                    |row| row.get(0),
                ))
            };
            if flags.has("--from-session") && flags.get("--from-session").is_none() {
                return fail(
                    crate::error::USAGE,
                    "usage: rolekit desk answer --key KEY --choice N --from-session <session_id>",
                );
            }
            if let Some(id) = flags.get("--from-session")
                && (!crate::key::is_agent_id(id) || !holds_lease(id)?)
            {
                return fail(
                    NONE,
                    "DSK-27: --from-session names no session id; valid command: rolekit desk answer --key KEY --choice N --from-session <session_id>",
                );
            }
            let choice = flags.need("--choice")?.parse::<usize>().map_err(|_| {
                refused(
                    "DSK-27",
                    "invalid Desk choice",
                    "rolekit desk answer --key KEY --choice N",
                )
            })?;
            let key = flags.need("--key")?;
            chat::answer_choice(&mut db, scope, key, choice, now)?;
            event(&db, scope, "desk_answer", key, "DSK-27")
        }
        "inbox" => {
            flags.only(&["--ack", "--revision"])?;
            let tx = super::transaction(&mut db)?;
            let caller = crate::ledger::caller::from_env(&tx)?;
            let lease = caller.lease("desk inbox")?;
            if lease.scope != scope {
                return Err(refused(
                    "LSE-3",
                    "Desk inbox scope does not match the active lease",
                    "rolekit desk inbox (the lease names the scope)",
                ));
            }
            let role = &lease.role_key;
            if let Some(key) = flags.get("--ack") {
                let revision = flags.need("--revision")?.parse().map_err(|_| {
                    refused(
                        "DSK-27",
                        "invalid Desk answer revision",
                        "rolekit desk inbox --ack KEY --revision N",
                    )
                })?;
                chat::acknowledge(
                    &tx,
                    scope,
                    role,
                    &chat::Answer {
                        key: key.into(),
                        revision,
                        body: String::new(),
                    },
                )?;
                event(&tx, scope, "desk_inbox_ack", key, "DSK-27")?;
                return sql(tx.commit());
            }
            let answers = chat::pending_answers(&tx, scope, role)?;
            sql(tx.commit())?;
            output(&answers)
        }
        "events" => {
            flags.only(&["--json"])?;
            audit::import_events(&mut db, scope)?;
            output(&audit::events(&db, scope)?)
        }
        "audit-sample" => {
            flags.only(&["--json"])?;
            audit::import_events(&mut db, scope)?;
            output(&audit::sample_week(&mut db, scope, now, 10)?)
        }
        "audit-escalation" => {
            flags.only(&["--role"])?;
            let role = flags.need("--role")?;
            if audit::check_ledger_rate(&db, scope, role, now, audit::threshold(home)?)? {
                println!("ALARM {role} under-escalation");
            }
            Ok(())
        }
        "view" => {
            flags.only(&["--json"])?;
            let view = store.render(10)?;
            if session.is_none() {
                reached(home, scope, &view, now)?;
            }
            output(&view)
        }
        "render" => {
            flags.only(&[])?;
            store.render(10)?;
            println!("{}", store.markdown_path().display());
            Ok(())
        }
        "deliver" => deliver(home, &store, &db, &flags, now),
        // F-92 (DSK-38): the operator records that the source of a job is resolved; `probe-moot`
        // then closes the item and informs each waiter.
        "resolve" => {
            flags.only(&["--key"])?;
            let key = flags.need("--key")?;
            let changed = sql(db.execute(
                "UPDATE desk_jobs SET resolved=1 WHERE scope=?1 AND key=?2",
                params![scope, key],
            ))?;
            if changed == 0 {
                return fail(
                    NONE,
                    format!(
                        "DSK-38: {key} has no recorded source job; valid command: rolekit desk list"
                    ),
                );
            }
            event(&db, scope, "desk_resolve", key, "DSK-38")?;
            println!("{key} source resolved");
            Ok(())
        }
        "probe-moot" => {
            flags.only(&["--key"])?;
            let key = flags.need("--key")?;
            chat::close_if_moot(&mut db, scope, key, now)?;
            event(&db, scope, "desk_moot", key, "DSK-38")?;
            println!("{key} closed as moot");
            Ok(())
        }
        "shadow" => shadow_command(&mut db, scope, operation.unwrap_or_default(), &flags, now),
        _ => fail(ERR, "unknown Desk command"),
    }
}

fn advisor_command(
    home: &Path,
    db: &mut Connection,
    scope: &str,
    operation: &str,
    flags: &Flags<'_>,
) -> Res<()> {
    let (project, class) = flags
        .need("--slice")?
        .split_once(':')
        .filter(|(project, class)| !project.is_empty() && !class.is_empty())
        .ok_or_else(|| {
            refused(
                "DSK-15",
                "Desk slice must be project:decision-class",
                "rolekit desk advisor status --slice <project>:<class>",
            )
        })?;
    match operation {
        "record" => {
            flags.only(&["--slice", "--item", "--agreed", "--override"])?;
            if flags.has("--agreed") == flags.has("--override") {
                return Err(refused(
                    "DSK-15",
                    "record exactly one owner comparison",
                    "rolekit desk advisor record --slice S --item KEY --agreed",
                ));
            }
            // F-93: an observation names a desk item of this scope.
            let item = flags.need("--item")?;
            let known: bool = sql(db.query_row(
                "SELECT EXISTS(SELECT 1 FROM desk_items WHERE scope=?1 AND key=?2)",
                params![scope, item],
                |row| row.get(0),
            ))?;
            if !known {
                return fail(
                    NONE,
                    format!(
                        "DSK-15: no desk item {item} in scope {scope}; valid command: rolekit desk list --all"
                    ),
                );
            }
            advisor::record_item(
                db,
                scope,
                project,
                class,
                flags.need("--item")?,
                flags.has("--agreed"),
            )?;
            event(
                db,
                scope,
                "desk_record",
                &format!("{project}:{class}"),
                "DSK-15",
            )?;
        }
        "status" => flags.only(&["--slice"])?,
        "promote" => {
            if flags.has("--confidence") {
                return Err(refused(
                    "DSK-18",
                    "promotion uses owner agreement",
                    "rolekit desk advisor promote --slice <project>:<class>",
                ));
            }
            flags.only(&["--slice"])?;
            advisor::approve(db, scope, project, class)?;
            event(
                db,
                scope,
                "desk_promote",
                &format!("{project}:{class}"),
                "DSK-15",
            )?;
        }
        "rule" => {
            flags.only(&["--slice", "--direction", "--approval"])?;
            let owner_required = match flags.need("--direction")? {
                "tighten" => true,
                "widen"
                    if approved(
                        home,
                        db,
                        scope,
                        &format!("{project}:{class}"),
                        flags.get("--approval"),
                    )? =>
                {
                    false
                }
                "widen" => {
                    return fail(
                        NONE,
                        "DSK-17: WAIT for owner approval; valid command: rolekit desk advisor rule --direction widen --approval <ask_id of a recorded owner approval>",
                    );
                }
                _ => {
                    return Err(refused(
                        "DSK-17",
                        "direction is tighten or widen",
                        "rolekit desk advisor rule --slice S --direction tighten",
                    ));
                }
            };
            advisor::set_owner_required(db, scope, project, class, owner_required)?;
            event(
                db,
                scope,
                "desk_rule",
                &format!("{project}:{class}"),
                "DSK-17",
            )?;
        }
        _ => {
            return Err(refused(
                "DSK-15",
                format!("unknown Desk advisor command `{operation}`"),
                "rolekit desk advisor status --slice <project>:<class>",
            ));
        }
    }
    println!("{}", advisor::status(db, scope, project, class)?);
    Ok(())
}

/// DSK-26 (F-101): the turn-end check of a free-text turn. A free-text question to the owner
/// outside the desk is refused; any other text passes. Both `rolekit desk check-turn` and the
/// adapter at a session turn end call it.
pub fn check_turn_text(text: &str) -> Res<()> {
    if is_owner_question(text) {
        chat::check_turn(chat::TurnEnd::QuestionOutsideDesk(text), |_| {
            fail(
                NONE,
                "DSK-26: a question to the owner outside the desk; valid command: rolekit desk check-turn --payload <structured ask JSON>",
            )
        })?;
    }
    Ok(())
}

/// DSK-26 (F-101): a turn that asks the owner a free-text question. A `?` inside a URL (with or
/// without a bracket or quote in front of it) is no
/// question; an instruction to reply with an approval is one.
fn is_owner_question(text: &str) -> bool {
    let bare: String = text
        .split_whitespace()
        .filter(|w| !w.contains("://"))
        .collect::<Vec<_>>()
        .join(" ");
    let low = bare.to_lowercase();
    bare.contains('?')
        || [
            "reply approve",
            "reply yes",
            "reply with",
            "please approve",
            "approve to",
            "let me know if",
        ]
        .iter()
        .any(|p| low.contains(p))
}

/// One `events` row for a desk transition or policy change (STO-3, F-04 e).
fn event(db: &Connection, scope: &str, kind: &str, subject: &str, req: &str) -> Res<()> {
    sql(db.execute(
        "INSERT INTO events (scope, kind, subject, detail_json, created_at) VALUES (?1,?2,?3,?4,?5)",
        params![scope, kind, subject, serde_json::json!({"requirement": req}).to_string(),
            crate::clock::rfc3339(crate::clock::now_secs()?)],
    ))?;
    Ok(())
}

/// DSK-17 (F-104): a widening rule needs an owner approval (`rolekit approval record`) of an ask
/// of this scope whose payload names this slice, as the whole word `desk-rule:<project>:<class>`,
/// and whose file still has the digest the approval recorded. One approval widens one slice once:
/// the single-use check and its `events` row share one write transaction. `--approval` takes
/// `ASK-<id>` or the bare id.
fn approved(
    home: &Path,
    db: &Connection,
    scope: &str,
    slice: &str,
    ask: Option<&str>,
) -> Res<bool> {
    let Some(id) = ask.and_then(|a| a.trim_start_matches("ASK-").parse::<i64>().ok()) else {
        return Ok(false);
    };
    sql(db.execute_batch("BEGIN IMMEDIATE"))?;
    let named = approved_in(home, db, scope, slice, id);
    let end = if matches!(named, Ok(true)) {
        "COMMIT"
    } else {
        "ROLLBACK"
    };
    sql(db.execute_batch(end))?;
    named
}

fn approved_in(home: &Path, db: &Connection, scope: &str, slice: &str, id: i64) -> Res<bool> {
    let row: Option<(String, String)> = sql(db
        .query_row(
            "SELECT m.payload_path, a.payload_sha256 FROM approvals a JOIN messages m ON m.id=a.ask_id
             WHERE a.ask_id=?1 AND m.scope=?2 AND m.kind IN ('ask','escalate')
               AND NOT EXISTS (SELECT 1 FROM events e WHERE e.kind='desk_rule_approval' AND e.subject=?3)",
            params![id, scope, format!("ASK-{id}")],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional())?;
    let Some((path, bound)) = row else {
        return Ok(false);
    };
    let path = std::path::PathBuf::from(path);
    let path = if path.is_absolute() {
        path
    } else {
        home.join(path)
    };
    let Ok(body) = std::fs::read(path) else {
        return Ok(false);
    };
    use sha2::Digest as _;
    let digest: String = sha2::Sha256::digest(&body)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let wanted = format!("desk-rule:{slice}");
    let named = digest == bound
        && String::from_utf8_lossy(&body)
            .split(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, ':' | '-' | '_' | '.')))
            .any(|word| word.trim_end_matches('.') == wanted);
    if named {
        event(
            db,
            scope,
            "desk_rule_approval",
            &format!("ASK-{id}"),
            "DSK-17",
        )?;
    }
    Ok(named)
}

/// DSK-22: the cost ceiling of one scope, roster `desk.cost_ceiling` (default 1).
fn cost_ceiling(home: &Path) -> Res<u32> {
    Ok(desk_setting(home, "cost_ceiling")?
        .as_ref()
        .and_then(serde_json::Value::as_u64)
        .map_or(1, |n| n as u32))
}

fn gate() -> Gate {
    use crate::adapters::{Adapter, FakeAdapter, Level, Verb, cli, paseo};
    let capabilities = match std::env::var("ROLEKIT_RUNNER").as_deref() {
        Ok("fake") => FakeAdapter::new().capabilities(),
        Ok("cli") => cli::capabilities(),
        Ok("paseo") => paseo::capabilities(),
        _ => return Gate::Open,
    };
    match capabilities.level(Verb::Gate) {
        Level::Enforced => Gate::Enforced,
        Level::Detected => Gate::Detected,
        Level::Open => Gate::Open,
    }
}

fn execute_command(
    home: &Path,
    db: &mut Connection,
    scope: &str,
    operation: Option<&str>,
    flags: &Flags<'_>,
) -> Res<()> {
    if operation == Some("inspect") {
        flags.only(&["--idempotency-key"])?;
        let state: Option<String> = sql(db
            .query_row(
                "SELECT state FROM desk_execution WHERE scope=?1 AND idempotency_key=?2",
                params![scope, flags.need("--idempotency-key")?],
                |row| row.get(0),
            )
            .optional())?;
        return match state {
            Some(state) => output(&state),
            None => Err(refused(
                "DSK-23",
                "Desk execution does not exist",
                "rolekit desk exec --template job-pause --key KEY --idempotency-key ID",
            )),
        };
    }
    if flags.has("--undo") {
        return Err(refused(
            "DSK-19",
            "undo comes from the registered template",
            "rolekit desk exec --template job-pause --key KEY --idempotency-key ID",
        ));
    }
    let gate = gate();
    if gate != Gate::Enforced {
        return Err(refused(
            "DSK-25",
            "adapter gate must be enforced",
            "rolekit doctor",
        ));
    }
    flags.only(&[
        "--template",
        "--key",
        "--idempotency-key",
        "--source-rev",
        "--policy-version",
    ])?;
    let template = flags.need("--template")?;
    if template != "job-pause" {
        return Err(refused(
            "DSK-20",
            "unregistered Desk action template",
            "rolekit desk exec --template job-pause --key KEY --idempotency-key ID",
        ));
    }
    let idempotency_key = flags.need("--idempotency-key")?;
    let key = flags.need("--key")?;
    let result = super::execute(
        db,
        &registry()?,
        gate,
        Request {
            scope,
            key,
            template,
            idempotency_key,
            source_revision: flags.need("--source-rev")?,
            policy_version: flags.need("--policy-version")?,
        },
        cost_ceiling(home)?,
    )?;
    if result == super::Execution::Applied {
        event(db, scope, "desk_exec", key, "DSK-20")?;
    }
    println!("{result:?}");
    Ok(())
}

fn registry() -> Res<Registry> {
    let mut registry = Registry::default();
    registry.register(
        "job-pause",
        super::Template {
            worst_case_cost: 1,
            apply: |tx, scope, key| {
                let (project, class): (String, String) = tx.query_row(
                    "SELECT project, decision_class FROM desk_jobs WHERE scope=?1 AND key=?2",
                    params![scope, key],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )?;
                if advisor::status(tx, scope, &project, &class).ok() != Some("active") {
                    return Err(rusqlite::Error::InvalidQuery);
                }
                let changed = tx.execute(
                    "UPDATE desk_jobs SET paused=1 WHERE scope=?1 AND key=?2 AND paused=0",
                    params![scope, key],
                )?;
                if changed != 1 {
                    return Err(rusqlite::Error::QueryReturnedNoRows);
                }
                Ok(())
            },
            undo: |tx, scope, key| {
                tx.execute(
                    "UPDATE desk_jobs SET paused=0 WHERE scope=?1 AND key=?2",
                    params![scope, key],
                )?;
                Ok(())
            },
            verify_undo: |tx, scope, key| {
                tx.query_row(
                    "SELECT paused=0 FROM desk_jobs WHERE scope=?1 AND key=?2",
                    params![scope, key],
                    |row| row.get(0),
                )
            },
        },
    )?;
    Ok(registry)
}

/// The owner saw each core desk item of the view (DSK-9, F-90).
fn reached(home: &Path, scope: &str, view: &view::View, now: i64) -> Res<()> {
    let keys: Vec<String> = view
        .decisions
        .iter()
        .chain(&view.hands)
        .map(|r| r.key.clone())
        .collect();
    crate::desk::cli::mark_reached(home, scope, &keys, now)
}

fn override_command(
    home: &Path,
    db: &mut Connection,
    scope: &str,
    flags: &Flags<'_>,
    now: i64,
) -> Res<()> {
    flags.only(&["--idempotency-key", "--answer", "--key"])?;
    let answer = flags.need("--answer")?;
    // F-93: an override of an item with an applied execution runs the inverse first and counts
    // against the slice, whichever flag names the item (DSK-14, DSK-16, DSK-23).
    let (key, id): (Option<String>, Option<String>) =
        match (flags.get("--key"), flags.get("--idempotency-key")) {
            (Some(key), _) => {
                let id: Option<String> = sql(db
                    .query_row(
                        "SELECT idempotency_key FROM desk_execution WHERE scope=?1 AND key=?2
                     AND state NOT IN ('undone','recovery') ORDER BY rowid DESC LIMIT 1",
                        params![scope, key],
                        |row| row.get(0),
                    )
                    .optional())?;
                (Some(key.to_string()), id)
            }
            (None, Some(id)) => {
                let key: Option<String> = sql(db
                    .query_row(
                        "SELECT key FROM desk_execution WHERE scope=?1 AND idempotency_key=?2",
                        params![scope, id],
                        |row| row.get(0),
                    )
                    .optional())?;
                (key, Some(id.to_string()))
            }
            (None, None) => {
                return Err(refused(
                    "DSK-23",
                    "desk override needs --key or --idempotency-key",
                    "rolekit desk override --key KEY --answer TEXT",
                ));
            }
        };
    let Some(id) = id else {
        let key = key.unwrap_or_default();
        crate::desk::cli::owner_override(home, &key, answer, now)?;
        println!("override recorded");
        return Ok(());
    };
    let outcome = super::override_answer(db, &registry()?, scope, &id, answer)?;
    event(db, scope, "desk_override", &id, "DSK-23")?;
    if let (Override::Delivered, Some(key)) = (&outcome, &key) {
        // The closed item counts as a miss of the advisor (DSK-14); the answer is queued once.
        crate::desk::cli::mark_override(home, key, now)?;
    }
    match outcome {
        Override::Delivered => {
            println!("inverse_verified");
            Ok(())
        }
        Override::Recovery => Err(refused(
            "DSK-24",
            "inverse failed and recovery was opened",
            "rolekit desk answer --key RECOVERY-<key> --choice 0",
        )),
    }
}

fn deliver(
    home: &Path,
    store: &boundary::ScopedStore,
    db: &Connection,
    flags: &Flags<'_>,
    now: i64,
) -> Res<()> {
    flags.only(&["--now"])?;
    let now = flags
        .get("--now")
        .map(|v| {
            crate::clock::parse_rfc3339(v).ok_or_else(|| {
                refused(
                    "DSK-36",
                    "invalid Desk delivery time",
                    "rolekit desk deliver --now 2026-01-31T09:00:00Z",
                )
            })
        })
        .transpose()?
        .unwrap_or(now);
    let Some(config) = desk_setting(home, "delivery")? else {
        return Err(refused(
            "DSK-36",
            "desk.delivery times are required in the roster",
            "set desk.delivery in roster.json, then rolekit desk deliver",
        ));
    };
    #[derive(serde::Deserialize)]
    struct Delivery {
        batch_minutes: [u16; 2],
        quiet_hours: (u16, u16),
        utc_offset_minutes: i16,
    }
    let config: Delivery = serde_json::from_value(config).map_err(|e| error(ERR, e))?;
    let schedule = view::Schedule::new(config.batch_minutes, config.quiet_hours)?;
    let local = now + i64::from(config.utc_offset_minutes) * 60;
    let minute = (local.rem_euclid(86_400) / 60) as u16;
    let day = local.div_euclid(86_400);
    if schedule.batch(minute).is_none() {
        println!("delivered 0");
    } else {
        let view = store.render(10)?;
        if schedule.claim(db, store.scope(), day, minute)?.is_some() {
            reached(home, store.scope(), &view, now)?;
            output(&view)?;
        } else {
            println!("delivered 0");
        }
    }
    Ok(())
}

/// One key of the roster `desk` section (F-91): the section `Roster::load` accepts.
pub(super) fn desk_setting(home: &Path, key: &str) -> Res<Option<serde_json::Value>> {
    Ok(roster(home)?.get("desk").and_then(|d| d.get(key)).cloned())
}

pub(super) fn roster(home: &Path) -> Res<serde_json::Value> {
    match std::fs::read(home.join("roster.json")) {
        Ok(body) => serde_json::from_slice(&body).map_err(|e| error(ERR, e)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(serde_json::Value::Null),
        Err(e) => Err(error(ERR, e)),
    }
}

fn shadow_command(
    db: &mut Connection,
    scope: &str,
    operation: &str,
    flags: &Flags<'_>,
    now: i64,
) -> Res<()> {
    flags.only(&["--legacy"])?;
    use sha2::{Digest, Sha256};
    let path = Path::new(flags.need("--legacy")?)
        .canonicalize()
        .map_err(|e| error(ERR, e))?;
    let name = format!("{:x}", Sha256::digest(path.as_os_str().as_encoded_bytes()));
    if operation == "rollback" {
        shadow::update(db, scope, &name, now, |list| {
            list.rollback(now).map(|()| true)
        })?;
        event(db, scope, "desk_shadow_rollback", &name, "DSK-40")?;
        println!("legacy list restored");
        return Ok(());
    }
    if !matches!(operation, "sync" | "retire-legacy") {
        return Err(refused(
            "DSK-40",
            format!("unknown Desk shadow command `{operation}`"),
            "rolekit desk shadow sync --legacy NAME",
        ));
    }

    let body = std::fs::read(path).map_err(|e| error(ERR, e))?;
    let snapshot: serde_json::Value = serde_json::from_slice(&body).map_err(|e| error(ERR, e))?;
    let legacy = snapshot["items"]
        .as_array()
        .ok_or_else(|| {
            refused(
                "DSK-40",
                "legacy list requires items",
                "rolekit desk shadow sync --legacy NAME",
            )
        })?
        .len();
    let desk = view::query(db, scope, usize::MAX, |_| Ok(()))?;
    let count = desk.decisions.len() + desk.hands.len();
    let digest = format!("{:x}", Sha256::digest(&body));

    if operation == "sync" {
        let cursor = format!("{now}:{digest}");
        shadow::update(db, scope, &name, now, |list| {
            list.advance(&cursor, legacy as u64, count as u64, now)
        })?;
        event(db, scope, "desk_shadow_sync", &name, "DSK-40")?;
        println!("{cursor}");
    } else {
        let retired = shadow::update(db, scope, &name, now, |list| {
            let synced_digest = list
                .cursor()
                .and_then(|cursor| cursor.split_once(':'))
                .map(|(_, digest)| digest);
            if count != legacy || synced_digest != Some(digest.as_str()) {
                return Ok(false);
            }
            list.retire(now)
        })?;
        if !retired {
            return fail(
                NONE,
                "DSK-40: retirement needs a week of shadow and a current matching snapshot; valid command: rolekit desk shadow sync --legacy NAME",
            );
        }
        event(db, scope, "desk_shadow_retire", &name, "DSK-40")?;
        println!("legacy list retired");
    }
    Ok(())
}
