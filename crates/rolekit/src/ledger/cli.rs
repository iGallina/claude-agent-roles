//! Command line of the ledger verbs. A session verb takes no receiver, no stamp and no origin: any
//! other flag exits `2` (VRB-1, VRB-2, ORG-1). Registered from `cli.rs` with `dispatch`.
use super::caller::{self, Caller};
use super::traits::{AskSpec, RosterView};
use super::{Ledger, addr, deliver, drill, open, refuse, status, verbs};
use crate::clock;
use crate::error::{DRIFT, ERR, Fail, OK, Res, fail};
use crate::runner::Runner;
use std::collections::BTreeMap;
use std::path::Path;

/// Commands this module owns.
pub const COMMANDS: [&str; 16] = [
    "report", "ask", "answer", "escalate", "delegate", "pending", "ack", "send", "deliver",
    "status", "drill", "decided", "approval", "door", "ingest", "state",
];

pub const USAGE: &str =
    "  report --status <DONE|BLOCKED|PARTIAL> [--payload P] [--task T] [--verdict V]   to the reply_to_role of the caller
  ask --options <JSON> [--due 10m] [--raise] [--topic T]  PROCEED, or WAIT ASK-<id>
  answer --id <ID> --payload <P> [--closes IDS] [--keep-open]   to the sender of row <ID>
  escalate --payload <P>                                  to the parent of reply_to_role
  delegate --role <ROLE_KEY> --payload <P> [--re <ROW>]   to a child role (--re: the order it answers)
  pending | ack --id <ID>                                 rows for the caller role, receipts
  send --to-role <ROLE_KEY> --payload <P> [--scope S] [--origin F]   operator only
  ingest --from-role <ROLE_KEY> --kind <KIND> [--task T] [--result R] [--to-role ROLE_KEY] [--payload P] [--key ID] --generation N   operator only
  state <ROLE_KEY> <running|tool|idle|closed> --generation N   operator only: the turn state of a holder
  deliver | status | drill lost-reply | deadlock-parent-child";

/// One role of the file roster: its parent type and whether that role takes an area.
struct RosterRole {
    parent: Option<String>,
    area_required: Option<bool>,
}

/// Roster for the CLI: `<home>/roster.json` or the `solo` preset; an optional `parent` for each role.
pub struct FileRoster(BTreeMap<String, RosterRole>);

impl FileRoster {
    pub fn load(home: &Path) -> Res<FileRoster> {
        let text = match std::fs::read_to_string(home.join("roster.json")) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                include_str!("../../../../presets/solo.json").to_string()
            }
            Err(e) => return fail(DRIFT, format!("roster.json unreadable: {e}")),
        };
        let v: serde_json::Value =
            serde_json::from_str(&text).or_else(|e| fail(DRIFT, format!("roster invalid: {e}")))?;
        let roles = v.get("roles").and_then(|r| r.as_object()).ok_or(Fail {
            code: DRIFT,
            msg: "roster has no roles".into(),
        })?;
        Ok(FileRoster(
            roles
                .iter()
                .map(|(k, r)| {
                    (
                        k.clone(),
                        RosterRole {
                            parent: r.get("parent").and_then(|p| p.as_str()).map(String::from),
                            area_required: r.get("area_required").and_then(|a| a.as_bool()),
                        },
                    )
                })
                .collect(),
        ))
    }
}

impl RosterView for FileRoster {
    fn has_type(&self, t: &str) -> bool {
        self.0.contains_key(t)
    }
    fn parent(&self, key: &str) -> Option<String> {
        // H-15: the child's suffix is the parent's area only when the parent role takes one.
        // On the solo preset owner-desk takes no area, so `task-worker+a` routes to `owner-desk`,
        // not to the key `owner-desk+a` that `retire` and `checked_key` refuse.
        let t = addr::role_type(key);
        let rest = key.strip_prefix(t).unwrap_or("");
        let p = self.0.get(t)?.parent.as_ref()?;
        let parent_takes_area = self.0.get(p)?.area_required == Some(true);
        if parent_takes_area {
            Some(format!("{p}{rest}"))
        } else {
            Some(p.clone())
        }
    }
}

struct Parsed {
    flags: BTreeMap<String, String>,
    raise: bool,
}

fn parse(cmd: &str, rest: &[String], allowed: &[&str], bools: &[&str]) -> Res<Parsed> {
    let mut p = Parsed {
        flags: BTreeMap::new(),
        raise: false,
    };
    let mut it = rest.iter();
    while let Some(x) = it.next() {
        if bools.contains(&x.as_str()) {
            p.raise = true;
            p.flags.insert(x.clone(), String::new());
        } else if allowed.contains(&x.as_str()) {
            let Some(v) = it.next() else {
                return fail(crate::error::USAGE, format!("{x} needs a value"));
            };
            p.flags.insert(x.clone(), v.clone());
        } else {
            return Err(refuse(
                "VRB-1",
                format!(
                    "`{cmd}` takes no {x:?}: code computes receiver, stamps and origin. usage:\n{USAGE}"
                ),
            ));
        }
    }
    Ok(p)
}

/// F-36: a payload is copied to `<home>/payloads/<hash>-<name>` and the row stores that absolute
/// path: a holder in another directory reads it, and the sender cannot change it after the send.
/// A path that is no file stays as given: the verb refuses it.
fn store_payloads(home: &Path, p: &mut Parsed) -> Res<()> {
    use sha2::{Digest, Sha256};
    let Some(path) = p.flags.get("--payload").cloned() else {
        return Ok(());
    };
    if !Path::new(&path).is_file() {
        return Ok(());
    }
    let io = |what: &str, e: std::io::Error| Fail {
        code: ERR,
        msg: format!("{what}: {e}"),
    };
    let bytes = std::fs::read(&path).map_err(|e| io(&path, e))?;
    let hash: String = Sha256::digest(&bytes)
        .iter()
        .take(8)
        .map(|b| format!("{b:02x}"))
        .collect();
    let name: String = Path::new(&path)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let dir = home.join("payloads");
    std::fs::create_dir_all(&dir).map_err(|e| io("payloads", e))?;
    let dest = dir.join(format!("{hash}-{name}"));
    if !dest.exists() {
        std::fs::write(&dest, &bytes).map_err(|e| io("payloads", e))?;
    }
    let dest = dest.to_path_buf();
    p.flags
        .insert("--payload".into(), dest.to_string_lossy().into_owned());
    Ok(())
}

fn need<'a>(p: &'a Parsed, flag: &str) -> Res<&'a str> {
    p.flags.get(flag).map(String::as_str).ok_or(Fail {
        code: crate::error::USAGE,
        msg: format!("missing {flag}"),
    })
}

fn id_arg(p: &Parsed) -> Res<i64> {
    need(p, "--id")?
        .trim_start_matches("ASK-")
        .parse()
        .or_else(|_| fail(crate::error::USAGE, "--id is not a row id"))
}

/// Runs a ledger command. `None` when `cmd` is not one of `COMMANDS`.
pub fn dispatch(cmd: &str, rest: &[String], home: &Path, runner: &dyn Runner) -> Option<Res<i32>> {
    COMMANDS
        .contains(&cmd)
        .then(|| run(cmd, rest, home, runner))
}

fn run(cmd: &str, rest: &[String], home: &Path, runner: &dyn Runner) -> Res<i32> {
    if cmd == "drill" {
        return drill::command(rest);
    }
    // Parse the whole line first: a refused line touches no store.
    const KEY: &str = "--idempotency-key";
    let p = match cmd {
        "report" => parse(
            cmd,
            rest,
            &["--status", "--payload", "--task", "--verdict", KEY],
            &[],
        )?,
        "ask" => parse(
            cmd,
            rest,
            &["--options", "--due", "--topic", KEY],
            &["--raise"],
        )?,
        "answer" => parse(
            cmd,
            rest,
            &["--id", "--payload", "--closes", KEY],
            &["--keep-open"],
        )?,
        "escalate" => parse(cmd, rest, &["--payload", KEY], &[])?,
        "ingest" => parse(
            cmd,
            rest,
            &[
                "--from-role",
                "--kind",
                "--task",
                "--result",
                "--to-role",
                "--payload",
                "--key",
                "--generation",
            ],
            &[],
        )?,
        "state" => Parsed {
            flags: BTreeMap::new(),
            raise: false,
        },
        "delegate" => parse(cmd, rest, &["--role", "--payload", "--re", KEY], &[])?,
        "ack" => parse(cmd, rest, &["--id"], &[])?,
        "send" => parse(
            cmd,
            rest,
            &["--to-role", "--payload", "--scope", "--origin", KEY],
            &[],
        )?,
        "approval" | "door" | "decided" => Parsed {
            flags: BTreeMap::new(),
            raise: false,
        },
        _ => parse(cmd, rest, &[], &[])?,
    };
    if cmd == "send" {
        addr::parse(need(&p, "--to-role")?)?;
    }
    let mut p = p;
    store_payloads(home, &mut p)?;
    let conn = open(home)?;
    let roster = FileRoster::load(home)?;
    let events = crate::wiring::DbEvents { conn: &conn };
    let admission = crate::wiring::RosterAdmission(crate::state::Roster::load(home)?);
    let real_door = crate::door::RealDoor::cwd();
    let l = Ledger {
        conn: &conn,
        now: clock::now_secs()?,
        roster: &roster,
        door: &real_door,
        admission: &admission,
        events: &events,
        runner,
    };
    let who = caller::from_env(&conn)?;
    let key = p.flags.get(KEY).map(String::as_str);
    if crate::door_cli::COMMANDS.contains(&cmd) {
        return crate::door_cli::run(&l, &who, cmd, rest);
    }
    match cmd {
        "report" => {
            println!(
                "row {}",
                verbs::report_with(
                    &l,
                    &who,
                    need(&p, "--status")?,
                    p.flags.get("--payload").map(String::as_str),
                    key,
                    p.flags.get("--task").map(String::as_str),
                    p.flags.get("--verdict").map(String::as_str),
                )?
                .id
            )
        }
        "ask" => {
            let path = need(&p, "--options")?;
            let text = std::fs::read_to_string(path)
                .or_else(|e| fail(ERR, format!("--options unreadable: {e}")))?;
            let mut spec = AskSpec::parse(&text)?;
            spec.raise |= p.raise;
            let topic = p.flags.get("--topic").map(String::as_str);
            if let Some(t) = topic {
                crate::door::check_topic(t)?;
                // C-A-12c: an owner topic always waits for owner/parent review.
                spec.raise = true;
            }
            let verdict = l.door.classify(&spec)?;
            let (m, line) = verbs::ask(
                &l,
                &who,
                &spec,
                p.flags.get("--due").map(String::as_str),
                key,
            )?;
            println!("{line}");
            for extra in crate::origin::after_ask(&conn, home, &m, &verdict.rule, topic, path)? {
                println!("{extra}");
            }
            if line.starts_with("WAIT") {
                println!("{}", verbs::wait_hint(m.id));
            }
        }
        "answer" => {
            use crate::digest::answer as closing;
            let (id, payload) = (id_arg(&p)?, need(&p, "--payload")?);
            let flags = closing::Closing {
                ids: p.flags.get("--closes").map_or_else(Vec::new, |v| {
                    v.split(',').map(|i| i.trim().to_string()).collect()
                }),
                keep_open: p.flags.contains_key("--keep-open"),
            };
            // The limits are checked before the answer leaves; the items close after it is queued.
            let ask = verbs::get(&l, id)?;
            let config = match &ask {
                Some(ask) => {
                    let caller = &who.lease("answer")?.role_key;
                    closing::check(&conn, home, caller, ask, &flags)?
                }
                None => None,
            };
            println!("row {}", verbs::answer(&l, &who, id, payload, key)?.id);
            if let (Some(config), Some(ask)) = (config, ask) {
                match closing::close(&conn, &config, &ask, &flags, l.now as f64) {
                    Ok(lines) => lines.iter().for_each(|line| println!("{line}")),
                    // The answer is queued: a digest that cannot close keeps the item.
                    Err(e) => eprintln!("rolekit: the digest item stays open: {}", e.msg),
                }
            }
        }
        "escalate" => println!(
            "row {}",
            verbs::escalate(&l, &who, need(&p, "--payload")?, key)?.id
        ),
        "delegate" => {
            let role = need(&p, "--role")?;
            let re = p
                .flags
                .get("--re")
                .map(|v| {
                    v.trim_start_matches("ASK-")
                        .parse::<i64>()
                        .or_else(|_| fail(crate::error::USAGE, "--re is not a row id"))
                })
                .transpose()?;
            // Reserve, run, commit: Phase 1 reserves the child key and pool slot in a short write
            // transaction (or enqueues immediately if the child is already live); Phase 2 prepares
            // the brief and runs the runner wrapper with no write transaction held; Phase 3 claims
            // the reservation and commits the lease, pool slot, row and delivery record together.
            let spawn_roster =
                crate::spawn::spec::SpawnRoster::from_roster(&crate::state::Roster::load(home)?);
            let payload_path = need(&p, "--payload")?;
            // F-26: check the desk spawn gate before taking the write lock when a new child would
            // start (a repeat idempotency key or an already-active child starts no session).
            if let Ok(lease) = who.lease("delegate") {
                let skey = super::session_key(&lease.role_key, key);
                let is_repeat = match skey.as_deref() {
                    Some(k) => verbs::find_by_idempotency_key(&l, k)?.is_some(),
                    None => false,
                };
                if !is_repeat
                    && crate::leases::active(&conn, role)?.is_none()
                    && let Some(line) =
                        crate::desk::cli::spawn_gate(home, Some(&lease.scope), l.now)?
                {
                    return Err(Fail {
                        code: crate::error::NONE,
                        msg: line,
                    });
                }
            }

            // Phase 1: reserve (or enqueue for an already-live child).
            conn.execute_batch("BEGIN IMMEDIATE").map_err(super::db)?;
            let plan = (|| -> Res<verbs::DelegatePlan> {
                let plan =
                    verbs::reserve_delegate(&l, &who, &spawn_roster, role, payload_path, key, re)?;
                if let verbs::DelegatePlan::Done { ref row, created } = plan
                    && created
                {
                    crate::origin::brief_with_origin(&conn, home, row)?;
                    let row = verbs::get(&l, row.id)?.expect("row exists");
                    // H-11 (SPN-7): the child's prompt ends with the fixed report line.
                    crate::origin::delegate_prompt(&conn, home, &row)?;
                    let row = verbs::get(&l, row.id)?.expect("row exists");
                    return Ok(verbs::DelegatePlan::Done { row, created });
                }
                Ok(plan)
            })();
            let end = if plan.is_ok() { "COMMIT" } else { "ROLLBACK" };
            conn.execute_batch(end).map_err(super::db)?;
            let row = match plan? {
                verbs::DelegatePlan::Done { row, .. } => row,
                verbs::DelegatePlan::Reserved {
                    parent,
                    pool,
                    parent_id,
                    origin,
                    skey,
                    token,
                    row_id,
                } => {
                    // Phase 2: prepare the brief and run the runner outside any write transaction.
                    let brief = match crate::origin::prepare_delegate_brief(
                        home,
                        payload_path,
                        origin.as_deref(),
                        row_id,
                    ) {
                        Ok(b) => b,
                        Err(e) => {
                            crate::spawn::reserve::release(&conn, role, &token);
                            return Err(e);
                        }
                    };
                    let spec = crate::wiring::child_spawn_spec(
                        &spawn_roster,
                        &parent,
                        role,
                        &brief,
                        pool.as_ref(),
                    );
                    let sid = match runner.spawn_spec(&spec) {
                        Ok(s) => s,
                        Err(e) => {
                            crate::spawn::reserve::release(&conn, role, &token);
                            return Err(e);
                        }
                    };
                    let cleanup = |mut e: Fail| -> Fail {
                        crate::spawn::reserve::release(&conn, role, &token);
                        if let Some(left) = crate::runner::still_live(&sid, runner.discard(&sid)) {
                            e.msg = format!("{}; {left}", e.msg);
                        }
                        e
                    };

                    // Phase 3: claim reservation and commit lease, pool, row and delivery record.
                    if let Err(e) = conn.execute_batch("BEGIN IMMEDIATE").map_err(super::db) {
                        return Err(cleanup(e));
                    }
                    let committed = (|| -> Res<(verbs::Msg, bool)> {
                        if !crate::spawn::reserve::claim(&conn, role, &token)?
                            || crate::leases::active(&conn, role)?.is_some()
                            || crate::leases::is_rotating(&conn, role)?
                        {
                            return Err(refuse(
                                "LSE-1",
                                format!(
                                    "spawn reservation for {role} expired or was replaced before commit"
                                ),
                            ));
                        }
                        if let Some(ref k) = skey
                            && let Some(existing) = verbs::find_by_idempotency_key(&l, k)?
                        {
                            return Ok((existing, false));
                        }
                        let child = crate::leases::bind_in(
                            &conn,
                            &crate::leases::Bind {
                                role_key: role,
                                session_id: &sid,
                                spawned_by_role: Some(&parent.role_key),
                                reply_to_role: Some(&parent.role_key),
                                scope: &parent.scope,
                            },
                            &l.now_text(),
                        )?;
                        if let Some(p) = &pool {
                            crate::pools::bind_pool(&conn, role, &p.name, &parent.scope)?;
                        }
                        let (row, _) = verbs::enqueue_delegated(
                            &l,
                            &parent,
                            role,
                            &brief,
                            parent_id,
                            origin,
                            skey.as_deref(),
                            row_id,
                        )?;
                        deliver::started_with(&l, &row, &child)?;
                        Ok((row, true))
                    })();
                    let end = if committed.is_ok() {
                        "COMMIT"
                    } else {
                        "ROLLBACK"
                    };
                    if let Err(e) = conn.execute_batch(end).map_err(super::db) {
                        return Err(cleanup(e));
                    }
                    match committed {
                        Ok((row, true)) => row,
                        Ok((existing, false)) => {
                            if let Some(left) =
                                crate::runner::still_live(&sid, runner.discard(&sid))
                            {
                                eprintln!("rolekit: {left}");
                            }
                            existing
                        }
                        Err(e) => return Err(cleanup(e)),
                    }
                }
            };
            println!("row {}", row.id)
        }
        "pending" => {
            for m in verbs::pending(&l, &who)? {
                println!("{} {} {} {}", m.id, m.kind, m.from_role, m.status);
            }
        }
        "ack" => {
            verbs::ack(&l, &who, id_arg(&p)?)?;
        }
        "send" => {
            let m = verbs::send(
                &l,
                &who,
                need(&p, "--to-role")?,
                need(&p, "--payload")?,
                p.flags.get("--scope").map(String::as_str),
                key,
            )?;
            if let Some(f) = p.flags.get("--origin") {
                crate::origin::stamp(&conn, m.id, &crate::origin::read_origin(f)?)?;
            }
            println!("row {}", m.id);
        }
        "ingest" => {
            if matches!(who, Caller::Session(_)) {
                return Err(refuse("VRB-4", "ingest is an operator command"));
            }
            let m = super::ingest::ingest(
                &l,
                super::ingest::Ingest {
                    from_role: need(&p, "--from-role")?,
                    to_role: p.flags.get("--to-role").map(String::as_str),
                    kind: need(&p, "--kind")?,
                    task: p.flags.get("--task").map(String::as_str),
                    result: p.flags.get("--result").map(String::as_str),
                    payload: p.flags.get("--payload").map(String::as_str),
                    key: p.flags.get("--key").map(String::as_str),
                    generation: generation_arg(need(&p, "--generation")?)?,
                },
            )?;
            println!("row {}", m.id);
        }
        "state" => {
            if matches!(who, Caller::Session(_)) {
                return Err(refuse("VRB-4", "state is an operator command"));
            }
            let (role, word, generation) = match rest {
                [role, word, flag, n] if flag == "--generation" => {
                    (role.as_str(), word.as_str(), n)
                }
                _ => {
                    return fail(
                        crate::error::USAGE,
                        "usage: rolekit state <ROLE_KEY> <running|tool|idle|closed> --generation <N>",
                    );
                }
            };
            let generation = generation_arg(generation)?;
            addr::parse(role)?;
            let Some(state) = super::wake::Busy::parse(word) else {
                return fail(
                    crate::error::USAGE,
                    format!("state {word:?} is not running, tool, idle or closed"),
                );
            };
            if super::wake::set_state_of(&l, role, state, generation)? {
                println!("{role} {word}");
            } else {
                println!("{role} {word} dropped: generation {generation} is not active");
            }
        }
        "deliver" => {
            if matches!(who, Caller::Session(_)) {
                return Err(refuse("VRB-4", "deliver is an operator command"));
            }
            super::wake::feed_states(&l)?;
            let (table, bad_table) = super::wake::TimingTable::load_or_neutral(home);
            let d = deliver::deliver_with(&l, &table)?;
            for a in bad_table.iter().chain(&d.alarms) {
                println!("{a}");
            }
            for r in &d.refused {
                eprintln!("rolekit: {r}");
            }
            println!("delivered {}", d.delivered.len());
            for r in &d.failed {
                eprintln!("rolekit: {r}");
            }
            if !d.refused.is_empty() {
                return Ok(crate::error::NONE);
            }
            if !d.failed.is_empty() {
                return Ok(ERR);
            }
        }
        "status" => {
            for line in status::lines(&l)? {
                println!("{line}");
            }
        }
        _ => unreachable!("COMMANDS lists the verbs"),
    }
    Ok(OK)
}

fn generation_arg(g: &str) -> Res<i64> {
    g.parse().or_else(|_| {
        fail(
            crate::error::USAGE,
            format!("--generation {g:?} is not a number"),
        )
    })
}

/// The ledger part of `rolekit tick` at `now` (seconds): `stopped-no-report` rows and overdue-ask
/// alarms. Called by the one `tick` command in `cli.rs`.
pub fn tick(home: &Path, runner: &dyn Runner, now: i64) -> Res<Vec<String>> {
    let conn = open(home)?;
    let roster = FileRoster::load(home)?;
    let events = crate::wiring::DbEvents { conn: &conn };
    let admission = crate::wiring::RosterAdmission(crate::state::Roster::load(home)?);
    let real_door = crate::door::RealDoor::all();
    let l = Ledger {
        conn: &conn,
        now,
        roster: &roster,
        door: &real_door,
        admission: &admission,
        events: &events,
        runner,
    };
    super::wake::feed_states(&l)?;
    let (table, bad_table) = super::wake::TimingTable::load_or_neutral(home);
    let mut lines: Vec<String> = bad_table.into_iter().collect();
    lines.extend(super::tick::tick_with(&l, &table)?);
    lines.extend(crate::origin::route_stale_waits(&l)?);
    Ok(lines)
}
