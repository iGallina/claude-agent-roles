//! CLI entry points for Desk advisor, executor, chat, audit, delivery and shadow.
use super::{Gate, Override, Registry, Request, advisor, audit, boundary, chat, shadow, sql, view};
use crate::error::{ERR, Fail, NONE, Res, fail};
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
                | "probe-moot"),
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
                return fail(NONE, "expected a Desk option");
            }
            let (value, tail) = match rest {
                [value, tail @ ..] if !value.starts_with("--") => (*value, tail),
                _ => ("", rest),
            };
            if flags.insert(name, value).is_some() {
                return fail(NONE, format!("duplicate Desk option {name}"));
            }
            args = tail;
        }
        Ok(Self(flags))
    }

    fn get(&self, name: &str) -> Option<&'a str> {
        self.0.get(name).copied().filter(|v| !v.is_empty())
    }

    fn need(&self, name: &str) -> Res<&'a str> {
        self.get(name)
            .ok_or_else(|| error(NONE, format!("Desk requires {name}")))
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
            return fail(NONE, format!("unexpected Desk option {name}"));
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
        Err(_) => return fail(NONE, "Desk reader needs an active lease"),
    };
    let requested = flags
        .get("--scope")
        .or_else(|| session.is_none().then_some(DEFAULT_SCOPE));
    let scope = boundary::reader_scope(home, session.as_deref(), requested)?;
    if session.is_some() && !matches!(action, "view" | "render" | "check-turn" | "inbox") {
        return fail(NONE, "this Desk command requires the operator");
    }
    let store = boundary::ScopedStore::open(home, scope)?;
    let scope = store.scope();
    let mut db = store.connect()?;
    let now = crate::clock::now_secs()?;
    match action {
        "advisor" => advisor_command(&mut db, scope, operation.unwrap_or_default(), &flags),
        "exec" => execute_command(&mut db, scope, operation, &flags),
        "override" => override_command(&mut db, scope, &flags),
        "check-turn" => {
            flags.only(&["--payload"])?;
            let payload =
                std::fs::read_to_string(flags.need("--payload")?).map_err(|e| error(ERR, e))?;
            if !payload.trim().is_empty() {
                // This entry point receives owner-directed questions from the turn check.
                chat::check_turn(chat::TurnEnd::QuestionOutsideDesk(&payload), |_| {
                    fail(
                        NONE,
                        "DSK-26: submit the owner question through desk create with its recorded origin",
                    )
                })?;
            }
            Ok(())
        }
        "answer" => {
            flags.only(&["--key", "--choice", "--from-session"])?;
            let choice = flags
                .need("--choice")?
                .parse::<usize>()
                .map_err(|_| error(NONE, "invalid Desk choice"))?;
            chat::answer_choice(&mut db, scope, flags.need("--key")?, choice, now)
        }
        "inbox" => {
            flags.only(&["--ack", "--revision"])?;
            let tx = super::transaction(&mut db)?;
            let caller = crate::ledger::caller::from_env(&tx)?;
            let lease = caller.lease("desk inbox")?;
            if lease.scope != scope {
                return fail(NONE, "Desk inbox scope does not match the active lease");
            }
            let role = &lease.role_key;
            if let Some(key) = flags.get("--ack") {
                let revision = flags
                    .need("--revision")?
                    .parse()
                    .map_err(|_| error(NONE, "invalid Desk answer revision"))?;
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
            output(&store.render(10)?)
        }
        "render" => {
            flags.only(&[])?;
            store.render(10)?;
            println!("{}", store.markdown_path().display());
            Ok(())
        }
        "deliver" => deliver(home, &store, &db, &flags, now),
        "probe-moot" => {
            flags.only(&["--key"])?;
            let key = flags.need("--key")?;
            chat::close_if_moot(&mut db, scope, key, now)?;
            println!("{key} closed as moot");
            Ok(())
        }
        "shadow" => shadow_command(&mut db, scope, operation.unwrap_or_default(), &flags, now),
        _ => fail(ERR, "unknown Desk command"),
    }
}

fn advisor_command(
    db: &mut Connection,
    scope: &str,
    operation: &str,
    flags: &Flags<'_>,
) -> Res<()> {
    let (project, class) = flags
        .need("--slice")?
        .split_once(':')
        .filter(|(project, class)| !project.is_empty() && !class.is_empty())
        .ok_or_else(|| error(NONE, "Desk slice must be project:decision-class"))?;
    match operation {
        "record" => {
            flags.only(&["--slice", "--item", "--agreed", "--override"])?;
            if flags.has("--agreed") == flags.has("--override") {
                return fail(NONE, "record exactly one owner comparison");
            }
            advisor::record_item(
                db,
                scope,
                project,
                class,
                flags.need("--item")?,
                flags.has("--agreed"),
            )?;
        }
        "status" => flags.only(&["--slice"])?,
        "promote" => {
            if flags.has("--confidence") {
                return fail(NONE, "DSK-18: promotion uses owner agreement");
            }
            flags.only(&["--slice"])?;
            advisor::approve(db, scope, project, class)?;
        }
        "rule" => {
            flags.only(&["--slice", "--direction", "--owner-approved"])?;
            let owner_required = match flags.need("--direction")? {
                "tighten" => true,
                "widen" if flags.has("--owner-approved") => false,
                "widen" => return fail(NONE, "DSK-17: waiting for owner approval"),
                _ => return fail(NONE, "expected tighten or widen"),
            };
            advisor::set_owner_required(db, scope, project, class, owner_required)?;
        }
        _ => return fail(NONE, "unknown Desk advisor command"),
    }
    println!("{}", advisor::status(db, scope, project, class)?);
    Ok(())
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
            None => fail(NONE, "Desk execution does not exist"),
        };
    }
    if flags.has("--undo") {
        return fail(NONE, "DSK-19: undo comes from the registered template");
    }
    let gate = gate();
    if gate != Gate::Enforced {
        return fail(NONE, "DSK-25: adapter gate must be enforced");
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
        return fail(NONE, "DSK-20: unregistered Desk action template");
    }
    let idempotency_key = flags.need("--idempotency-key")?;
    let result = super::execute(
        db,
        &registry()?,
        gate,
        Request {
            scope,
            key: flags.need("--key")?,
            template,
            idempotency_key,
            source_revision: flags.need("--source-rev")?,
            policy_version: flags.need("--policy-version")?,
        },
        1,
    )?;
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

fn override_command(db: &mut Connection, scope: &str, flags: &Flags<'_>) -> Res<()> {
    flags.only(&["--idempotency-key", "--answer"])?;
    let id = flags.need("--idempotency-key")?;
    match super::override_answer(db, &registry()?, scope, id, flags.need("--answer")?)? {
        Override::Delivered => {
            println!("inverse_verified");
            Ok(())
        }
        Override::Recovery => fail(NONE, "DSK-24: inverse failed and recovery was opened"),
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
            crate::clock::parse_rfc3339(v).ok_or_else(|| error(NONE, "invalid Desk delivery time"))
        })
        .transpose()?
        .unwrap_or(now);
    let Some(config) = roster(home)?.get("desk_delivery").cloned() else {
        return fail(NONE, "desk_delivery times are required in the roster");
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
            output(&view)?;
        } else {
            println!("delivered 0");
        }
    }
    Ok(())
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
        println!("legacy list restored");
        return Ok(());
    }
    if !matches!(operation, "sync" | "retire-legacy") {
        return fail(NONE, "unknown Desk shadow command");
    }

    let body = std::fs::read(path).map_err(|e| error(ERR, e))?;
    let snapshot: serde_json::Value = serde_json::from_slice(&body).map_err(|e| error(ERR, e))?;
    let legacy = snapshot["items"]
        .as_array()
        .ok_or_else(|| error(NONE, "legacy list requires items"))?
        .len();
    let desk = view::query(db, scope, usize::MAX, |_| Ok(()))?;
    let count = desk.decisions.len() + desk.hands.len();
    let digest = format!("{:x}", Sha256::digest(&body));

    if operation == "sync" {
        let cursor = format!("{now}:{digest}");
        shadow::update(db, scope, &name, now, |list| {
            list.advance(&cursor, legacy as u64, count as u64, now)
        })?;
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
                "DSK-40: retirement needs a week of shadow and a current matching snapshot",
            );
        }
        println!("legacy list retired");
    }
    Ok(())
}
