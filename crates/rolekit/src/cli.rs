//! Command dispatch: resolve, set, retire, list, whoami, sweep. The guard runs first, except for
//! `--help` and `--version`.
use crate::clock;
use crate::error::{DRIFT, Fail, OK, ROSTER, Res, USAGE, fail};
use crate::guard;
use crate::holders;
use crate::key::{self, Key};
use crate::leases;
use crate::mon_cli;
use crate::runner::{self, Agent, Runner};
use crate::state::{Kind, Roster};
use serde_json::json;
use std::path::PathBuf;

const USAGE_TEXT: &str = "usage: rolekit <command>
  resolve <key>                        print the id of the live holder
  set <key> <id> --name N --desc D [--scope S] [--parent KEY]  record a holder (refuses a live holder)
  retire <key>                         free the key (label first, then state)
  list [--all] [--json]                entries with live status
  whoami                               the caller's key (from ROLEKIT_SESSION)
  operator init                        create the operator token file (mode 0600, outside the home)
  sweep                                drop archived or gone ephemeral entries
  report ask answer escalate delegate pending ack send deliver status drill decided approval door   ledger verbs
  chain start --id ID ...              worker, reviewer, fix loop, one report (chain start alone: usage)
  drill <name>                         blind-reader lost-reply deadlock-parent-child replace-holder spawn-gates closed-pool adapter desk-flood door-replay
  build [--check] [--root DIR]         generate role prompts and the PROTOCOL.md roster block
key: <role> | <role>+<area> (ephemeral roles: <role>+<task name>)
  desk <view|audit-sample> --scope S   owner desk view or weekly audit sample
  drill desk-flood [--steps 6-8]        offline desk drill, steps 1-8 (6-8: executor lane only)
env: ROLEKIT_HOME (required), ROLEKIT_NOW (RFC 3339 clock), ROLEKIT_RUNNER (fake)";

/// Which module runs a drill.
#[derive(Clone, Copy)]
enum DrillOwner {
    Monitor,
    Ledger,
    Lifecycle,
    Spawn,
    Doctor,
    DeskExec,
    DoorOrigin,
    Triage,
}

/// One table for every `rolekit drill <name>`.
const DRILLS: &[(&str, DrillOwner)] = &[
    ("blind-reader", DrillOwner::Monitor),
    ("lost-reply", DrillOwner::Ledger),
    ("deadlock-parent-child", DrillOwner::Ledger),
    ("replace-holder", DrillOwner::Lifecycle),
    ("spawn-gates", DrillOwner::Spawn),
    ("closed-pool", DrillOwner::Spawn),
    ("adapter", DrillOwner::Doctor),
    ("desk-flood", DrillOwner::DeskExec),
    ("door-replay", DrillOwner::DoorOrigin),
    ("bad-summarizer", DrillOwner::Triage),
];

/// `rolekit tick [--now TIME]`: the monitor tick, then the ledger tick, at one clock.
fn tick(home: &std::path::Path, rest: &[String]) -> Res<i32> {
    let code = mon_cli::run(home, "tick", rest)?; // checks the line and prints monitor alarms
    let now = match rest {
        [flag, t] if flag == "--now" => clock::parse_rfc3339(t).expect("mon_cli checked --now"),
        _ => clock::now_secs()?,
    };
    let runner = runner::from_env(home)?;
    for line in crate::ledger::cli::tick(home, runner.as_ref(), now)? {
        println!("{line}");
    }
    for line in crate::chain::tick_home(home, runner.as_ref(), now)? {
        println!("{line}");
    }
    let at = clock::rfc3339(now);
    for line in crate::wiring_lifecycle::drain_events(home, runner.as_ref())? {
        println!("{line}");
    }
    for line in crate::wiring_lifecycle::tick(home, runner.as_ref(), &at)? {
        println!("{line}");
    }
    for line in crate::spawn::cli_cmd::tick(home, &at)? {
        println!("{line}");
    }
    for line in crate::desk::cli::tick(home, now)? {
        println!("{line}");
    }
    for line in crate::receipt::cli::tick(home, now)? {
        println!("{line}");
    }
    Ok(code)
}

/// `rolekit status`: one block with the counters of the ledger, the desk and the doctor.
fn status(home: &std::path::Path, rest: &[String]) -> Res<i32> {
    if !rest.is_empty() {
        return fail(USAGE, "rolekit status takes no argument");
    }
    let l = crate::ledger::status::counters_of(&crate::ledger::open(home)?)?;
    let c = crate::doctor::Counters {
        hops_per_ask: l.hops_per_ask,
        two_way_reached_owner: l.two_way_reached_owner.max(0) as u64,
        ..Default::default()
    };
    let (dc, d, ceiling) = crate::desk::cli::status_parts(home, clock::now_secs()?)?;
    let c = crate::doctor::Counters {
        reached_owner_7d: dc.reached_owner_7d as u64,
        closed_by_owner_7d: dc.closed_by_owner_7d as u64,
        defects: dc.defects as u64,
        misses: dc.misses as u64,
        two_way_reached_owner: c.two_way_reached_owner.max(dc.two_way_reached_owner as u64),
        ..c
    };
    print!("{}", crate::doctor::render_status(&c, &d));
    println!("inflow_ceiling {ceiling}");
    println!(
        "false_one_way {}",
        crate::origin::false_one_way(&crate::ledger::open(home)?)?
    );
    Ok(OK)
}

fn drill(home: &std::path::Path, rest: &[String]) -> Res<i32> {
    let name = rest.first().map(String::as_str).unwrap_or("");
    let Some(&(_, owner)) = DRILLS.iter().find(|(n, _)| *n == name) else {
        let names: Vec<&str> = DRILLS.iter().map(|(n, _)| *n).collect();
        return fail(USAGE, format!("usage: rolekit drill <{}>", names.join("|")));
    };
    // GEN-2: no drill runs on a home without the sandbox mark, whichever module owns it.
    crate::drill::require_sandbox(home)?;
    match owner {
        DrillOwner::Monitor => mon_cli::run(home, "drill", rest),
        DrillOwner::Ledger => {
            let runner = runner::from_env(home)?;
            crate::ledger::cli::dispatch("drill", rest, home, runner.as_ref())
                .expect("listed command")
        }
        DrillOwner::Lifecycle => crate::lifecycle::drill::run(rest).map(|()| OK),
        DrillOwner::Spawn => crate::spawn::cli_cmd::dispatch("drill", rest, home),
        DrillOwner::DoorOrigin => crate::door_cli::drill(rest),
        DrillOwner::Doctor => {
            crate::doctor::dispatch("drill", rest, home).expect("doctor owns drill")
        }
        // `drill desk-flood` runs steps 1-8 (F-96); `--steps 6-8` keeps the executor lane alone.
        DrillOwner::DeskExec => crate::desk_executor::dispatch("drill", rest, home)
            .unwrap_or_else(|| fail(USAGE, "usage: rolekit drill desk-flood [--steps 6-8]"))
            .map(|()| OK),
        DrillOwner::Triage => crate::triage::cli::drill_bad_summarizer().map(|()| OK),
    }
}

fn usage() -> String {
    USAGE_TEXT.replacen("\nkey:", &format!("\n{}\nkey:", mon_cli::USAGE_TEXT), 1)
}

pub fn main(args: Vec<String>) -> i32 {
    let before = refused_count();
    match run(&args) {
        Ok(code) => {
            // H-08 (STO-3): a handler may return Ok(2) after printing its refusal. The one
            // writer covers it; `check` and `push-guard` stay pure (GRD-1).
            if code == crate::error::NONE && !pure_command(&args) {
                record_exit_2(&args, "", before);
            }
            code
        }
        Err(Fail { code, msg }) => {
            eprintln!("rolekit: {msg}");
            if code == crate::error::NONE {
                record_exit_2(&args, &msg, before);
            }
            code
        }
    }
}

/// Commands that must leave no row, even when they refuse (GRD-1).
fn pure_command(args: &[String]) -> bool {
    matches!(
        args.first().map(String::as_str),
        Some("check" | "push-guard")
    )
}

/// The `refused` rows of the store of `ROLEKIT_HOME`; `None` when there is no store to count.
fn refused_count() -> Option<i64> {
    let home = guard::check().ok()?;
    let conn = crate::db::open(&home).ok()?;
    conn.query_row(
        "SELECT count(*) FROM events WHERE kind = 'refused'",
        [],
        |r| r.get(0),
    )
    .ok()
}

/// F-04 (STO-3): one writer for each exit 2 on an existing store. A site that wrote its own
/// `refused` row during this run keeps its row and gets no second one.
fn record_exit_2(args: &[String], msg: &str, before: Option<i64>) {
    let Ok(home) = guard::check() else { return };
    let Some(after) = refused_count() else { return };
    if before.is_some_and(|b| after > b) {
        return;
    }
    // `refused <ID>: ...` or `refused <ID>. Valid: ...`: the id is the requirement; the text of a
    // refusal never reaches the row (it can name a session id, STO-5).
    let req: String = msg
        .strip_prefix("refused ")
        .map(|t| {
            t.chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '-')
                .collect()
        })
        .filter(|r: &String| !r.is_empty())
        .unwrap_or_else(|| "exit-2".to_string());
    let cmd = args.first().map(String::as_str).unwrap_or("");
    record_refused(&home, cmd, &req, None);
}

/// Commands that only the operator runs (`GEN-6`).
fn operator_verb(cmd: &str, rest: &[String]) -> bool {
    let sub = rest.first().map(String::as_str).unwrap_or("");
    match cmd {
        "set" | "retire" | "sweep" | "resolve" | "rotate" | "archive" => true,
        "approval" => sub == "record",
        "door" => sub == "mark-reversible",
        "outward" => matches!(sub, "approve" | "send" | "probe" | "reconcile"),
        "desk" => {
            matches!(sub, "close" | "answer" | "probe-moot" | "resolve")
                || sub.starts_with("record-")
                || (sub == "advisor"
                    && matches!(rest.get(1).map(String::as_str), Some("record" | "promote")))
        }
        "pool" => matches!(sub, "upsert" | "close" | "reopen"),
        "monitor" => matches!(sub, "register" | "require-canary"),
        "tick" => rest.iter().any(|a| a == "--now"),
        _ => false,
    }
}

/// H-02: `status` and `pool list` had no caller gate of their own. Each resolves a set session
/// to an active lease; the other commands already refuse a session with no active lease.
fn lease_gate(cmd: &str, rest: &[String]) -> bool {
    cmd == "status" || (cmd == "pool" && rest.first().is_some_and(|s| s == "list"))
}

/// F-05: each call with no session needs the operator proof, except the closed list.
fn needs_proof(cmd: &str, rest: &[String]) -> bool {
    match cmd {
        "doctor" | "beat" | "check" | "drill" | "operator" | "init" | "presets" | "preset" => false,
        "tick" => operator_verb(cmd, rest),
        // The scheduled jobs, like `tick`.
        "digest" => !matches!(rest.first().map(String::as_str), Some("tick" | "fallback")),
        _ => true,
    }
}

/// G-01: `init` makes a home. A session never runs it, a live home never turns into a sandbox,
/// and `init` of an existing live home needs the operator proof.
fn init_gate(
    home: &std::path::Path,
    rest: &[String],
    has_store: bool,
    session_set: bool,
) -> Res<()> {
    if session_set {
        return refuse_cmd(
            home,
            "init",
            "GEN-6",
            "`init` is an operator verb and the caller is a session",
            "rolekit operator init, run by the operator",
            None,
        );
    }
    if !has_store || crate::db::is_sandbox(home) {
        return Ok(());
    }
    if rest.iter().any(|a| a == "--sandbox") {
        return refuse_cmd(
            home,
            "init",
            "GEN-6",
            "a live home is never turned into a sandbox",
            "ROLEKIT_HOME=$(mktemp -d) rolekit init --sandbox",
            None,
        );
    }
    crate::ledger::caller::require_operator(home)
}

/// `rolekit operator init`: create the operator token file; print its path, never the token.
fn operator_cmd(home: &std::path::Path, rest: &[String]) -> Res<i32> {
    if rest != ["init"] {
        return fail(USAGE, "usage: rolekit operator init");
    }
    let path = crate::ledger::caller::init_token(home)?;
    println!("operator token written to {} (mode 0600)", path.display());
    Ok(OK)
}

fn run(args: &[String]) -> Res<i32> {
    let Some((cmd, rest)) = args.split_first() else {
        // No command: the usage text, then the guard decides nothing: nothing was asked.
        println!("{}", usage());
        return fail(USAGE, "no command");
    };
    match cmd.as_str() {
        "-h" | "--help" | "help" => {
            println!("{}", usage());
            return Ok(OK);
        }
        "-V" | "--version" | "version" => {
            println!(
                "rolekit {} {}",
                env!("CARGO_PKG_VERSION"),
                env!("ROLEKIT_GIT_SHA")
            );
            return Ok(OK);
        }
        _ => {}
    }
    // `build` reads the repository, never the store: no guard, no roster.
    if cmd == "build" {
        return crate::build::main(rest);
    }
    let home = guard::check()?;
    clock::trust_env(crate::db::is_sandbox(&home));
    // N-03: a command on a home with no store is exit 1 and makes no store. `init` makes it.
    let has_store = home.join(crate::db::DB_FILE).exists();
    if !has_store
        && !matches!(
            cmd.as_str(),
            "init" | "doctor" | "check" | "drill" | "presets" | "preset"
        )
    {
        return fail(
            USAGE,
            format!(
                "no store at {}: run rolekit init",
                home.join(crate::db::DB_FILE).display()
            ),
        );
    }
    let raw_session = std::env::var("ROLEKIT_SESSION").ok();
    // H-02, H-03: a set-but-blank variable is no session; a set non-blank one must name an
    // active lease. The raw non-empty form still refuses `init` and `operator`.
    let session_set = raw_session.as_deref().is_some_and(|s| !s.trim().is_empty());
    let raw_session_set = raw_session.as_deref().is_some_and(|s| !s.is_empty());
    if cmd == "init" {
        init_gate(&home, rest, has_store, raw_session_set)?;
    }
    // GEN-6: a session never runs `operator init` or a monitor registration.
    if raw_session_set && cmd == "monitor" && operator_verb(cmd, rest) {
        return refuse_cmd(
            &home,
            cmd,
            "GEN-6",
            format!(
                "`{cmd} {}` is an operator verb and the caller is a session",
                rest[0]
            ),
            "rolekit report --status <STATE> --payload <PATH>",
            None,
        );
    }
    // F-01, F-05: with no session, every command outside the closed list needs the operator
    // proof. `init` and `operator` carry their own gate.
    if !matches!(cmd.as_str(), "init" | "operator") && !session_set && needs_proof(cmd, rest) {
        crate::ledger::caller::require_operator(&home)?;
    }
    // H-02, H-03: the two read commands that had no caller gate of their own resolve a set
    // session to an active lease before dispatch. The other commands already refuse a session
    // with no active lease (or refuse every session), each with its own requirement id.
    if session_set && lease_gate(cmd, rest) {
        let conn = crate::db::open(&home)?;
        match crate::ledger::caller::resolve(&conn, raw_session.as_deref())? {
            crate::ledger::caller::Caller::Session(_) => {}
            crate::ledger::caller::Caller::Operator => {
                unreachable!("a set, non-blank session resolves to a lease")
            }
        }
    }
    if cmd == "operator" {
        return operator_cmd(&home, rest);
    }
    if cmd == "init"
        && let Some(code) =
            crate::build::init_preset(&home, rest, |r| mon_cli::run(&home, "init", r))?
    {
        return Ok(code);
    }
    if cmd == "drill" {
        return drill(&home, rest);
    }
    if cmd == "status" {
        return status(&home, rest);
    }
    if cmd == "tick" {
        return tick(&home, rest);
    }
    if cmd == "chain" {
        let runner = runner::from_env(&home)?;
        return crate::chain::cli::run(&home, rest, runner.as_ref());
    }
    if cmd == "rotate" || cmd == "archive" {
        let runner = runner::from_env(&home)?;
        return crate::wiring_lifecycle::run_verb(cmd, rest, &home, runner.as_ref());
    }
    if let Some(result) = crate::receipt::cli::dispatch(cmd, rest, &home) {
        return result;
    }
    if let Some(result) = crate::digest::cli::dispatch(cmd, rest, &home) {
        return result;
    }
    if let Some(result) = crate::triage::cli::dispatch(cmd, rest, &home) {
        return result;
    }
    if mon_cli::COMMANDS.contains(&cmd.as_str()) {
        return mon_cli::run(&home, cmd, rest);
    }
    if crate::ledger::cli::COMMANDS.contains(&cmd.as_str()) {
        let runner = runner::from_env(&home)?;
        return crate::ledger::cli::dispatch(cmd, rest, &home, runner.as_ref())
            .expect("listed command");
    }
    if crate::spawn::cli_cmd::handles(cmd) {
        return crate::spawn::cli_cmd::dispatch(cmd, rest, &home);
    }
    // The desk store check of `doctor` runs first: it returns only on a blocker.
    if let Some(result) = crate::desk_executor::dispatch(cmd, rest, &home) {
        return result.map(|()| OK);
    }
    if let Some(r) = crate::desk::cli::dispatch(cmd, rest, &home) {
        return r;
    }
    if let Some(r) = crate::doctor::dispatch(cmd, rest, &home) {
        return r;
    }
    // The whole command line is checked before the roster or the store is read.
    let a = parse_cmd(cmd, rest)?;
    // GEN-6, interim until the owner settles what identifies the operator (council Q1): the
    // operator verbs of this module refuse a caller that carries `ROLEKIT_SESSION`.
    if matches!(cmd.as_str(), "set" | "retire" | "sweep")
        && std::env::var("ROLEKIT_SESSION").is_ok_and(|s| !s.is_empty())
    {
        return refuse_cmd(
            &home,
            cmd,
            "GEN-6",
            format!("`{cmd}` is an operator verb and the caller is a session"),
            "rolekit report --status <STATE> --payload <PATH>",
            None,
        );
    }
    let roster = Roster::load(&home)?;
    let runner = runner::from_env(&home)?;
    let ctx = Ctx {
        home,
        runner: runner.as_ref(),
    };
    match cmd.as_str() {
        "resolve" => resolve(&ctx, &roster, a),
        "set" => set(&ctx, &roster, a),
        "retire" => retire(&ctx, &roster, a),
        "list" => list(&ctx, &roster, a),
        "whoami" => whoami(&ctx),
        "sweep" => sweep(&ctx, &roster),
        _ => unreachable!("parse_cmd refuses unknown commands"),
    }
    .map(|()| OK)
}

struct Ctx<'a> {
    home: PathBuf,
    runner: &'a dyn Runner,
}

/// Best-effort STO-3 refusal event on an initialized store (never creates `rolekit.db`, and
/// never writes session ids into `detail_json`, STO-5).
fn record_refused(home: &std::path::Path, cmd: &str, req: &str, scope: Option<&str>) {
    let Ok(conn) = crate::db::open(home) else {
        return;
    };
    let scope = scope
        .filter(|s| !s.is_empty())
        .unwrap_or(crate::wiring::SET_SCOPE);
    let at = clock::now().unwrap_or_default();
    let _ = conn.execute(
        "INSERT INTO events (scope, kind, subject, detail_json, created_at) VALUES (?1, 'refused', ?2, ?3, ?4)",
        rusqlite::params![scope, cmd, json!({ "req": req }).to_string(), at],
    );
}

fn refuse_cmd<T>(
    home: &std::path::Path,
    cmd: &str,
    req: &str,
    why: impl std::fmt::Display,
    valid: &str,
    scope: Option<&str>,
) -> Res<T> {
    record_refused(home, cmd, req, scope);
    crate::error::refuse_why(req, why, valid)
}

/// Flags and positionals per command. Exit 1 for usage errors.
fn parse_cmd(cmd: &str, rest: &[String]) -> Res<Args> {
    let (value_flags, bool_flags, npos): (&[&str], &[&str], usize) = match cmd {
        "resolve" | "retire" => (&[], &[], 1),
        "set" => (&["--name", "--desc", "--scope", "--parent"], &[], 2),
        "list" => (&[], &["--all", "--json"], 0),
        "whoami" | "sweep" => (&[], &[], 0),
        other => return fail(USAGE, format!("unknown command {other:?}\n{}", usage())),
    };
    let a = parse_args(rest, value_flags, bool_flags)?;
    if a.pos.len() != npos {
        return fail(
            USAGE,
            format!(
                "rolekit {cmd}: expected {npos} argument(s), got {}\n{}",
                a.pos.len(),
                usage()
            ),
        );
    }
    if cmd == "set" {
        if a.name.is_none() || a.desc.is_none() {
            return fail(USAGE, "rolekit set needs --name and --desc");
        }
        if let Some(p) = &a.parent
            && let Err(e) = crate::ledger::addr::parse(p)
        {
            return fail(USAGE, format!("--parent is not a role key: {}", e.msg));
        }
        if !key::is_agent_id(&a.pos[1]) {
            return fail(
                USAGE,
                format!(
                    "rolekit set needs the full session id (8-4-4-4-12 hex), got {:?}",
                    a.pos[1]
                ),
            );
        }
    }
    Ok(a)
}

struct Args {
    pos: Vec<String>,
    name: Option<String>,
    desc: Option<String>,
    scope: Option<String>,
    parent: Option<String>,
    all: bool,
    json: bool,
}

fn parse_args(rest: &[String], value_flags: &[&str], bool_flags: &[&str]) -> Res<Args> {
    let mut a = Args {
        pos: vec![],
        name: None,
        desc: None,
        scope: None,
        parent: None,
        all: false,
        json: false,
    };
    let mut it = rest.iter();
    while let Some(x) = it.next() {
        match x.as_str() {
            f @ ("--name" | "--desc" | "--scope" | "--parent") if value_flags.contains(&f) => {
                let Some(v) = it.next() else {
                    return fail(USAGE, format!("{f} needs a value"));
                };
                match f {
                    "--name" => a.name = Some(v.clone()),
                    "--desc" => a.desc = Some(v.clone()),
                    "--scope" => a.scope = Some(v.clone()),
                    "--parent" => a.parent = Some(v.clone()),
                    _ => unreachable!(),
                }
            }
            "--all" if bool_flags.contains(&"--all") => a.all = true,
            "--json" if bool_flags.contains(&"--json") => a.json = true,
            f if f.starts_with("--") => return fail(USAGE, format!("unknown flag {f}")),
            _ => a.pos.push(x.clone()),
        }
    }
    Ok(a)
}

/// Parses the key and checks it against the roster: the role exists and the key shape fits its
/// kind (ephemeral roles need `+<task name>`).
fn checked_key(home: &std::path::Path, cmd: &str, roster: &Roster, s: &str) -> Res<(Key, Kind)> {
    let key = match key::parse(s) {
        Ok(k) => k,
        Err(e) => {
            let req = if e.contains("KEY-3") {
                "KEY-3"
            } else if e.contains("KEY-2") {
                "KEY-2"
            } else {
                "KEY-1"
            };
            record_refused(home, cmd, req, None);
            return fail(ROSTER, e);
        }
    };
    let Some(role) = roster.roles.get(&key.role) else {
        return refuse_cmd(
            home,
            cmd,
            "KEY-4",
            format!("role {:?} is not in the roster", key.role),
            "use a role declared in roster.json",
            None,
        );
    };
    if role.area_required == Some(true) && key.area.is_none() {
        return refuse_cmd(
            home,
            cmd,
            "KEY-4",
            format!("{} needs an area", key.role),
            &format!("{}+<area>", key.role),
            None,
        );
    }
    if role.area_required == Some(false) && key.area.is_some() {
        return refuse_cmd(
            home,
            cmd,
            "KEY-4",
            format!("{} takes no area", key.role),
            &key.role,
            None,
        );
    }
    // An ephemeral role names its task as the area: `task-worker+fix-race`.
    if role.kind == Kind::Ephemeral && key.area.is_none() {
        return refuse_cmd(
            home,
            cmd,
            "KEY-4",
            format!("{} is ephemeral and needs a task segment", key.role),
            &format!("{}+<task-name>", key.role),
            None,
        );
    }
    Ok((key, role.kind))
}

/// Ephemeral leases whose session is archived or gone become `vacant`. `strict` turns a runner
/// error into a failure; otherwise the lease stays and the next run retries.
fn sweep_ephemeral(
    runner: &dyn Runner,
    conn: &rusqlite::Connection,
    roster: &Roster,
    strict: bool,
) -> Res<usize> {
    let at = clock::now()?;
    let mut n = 0;
    for h in holders::active(conn)? {
        let role = crate::key::parse(&h.key)
            .map(|k| k.role)
            .unwrap_or_default();
        if kind_of(roster, &role) != Kind::Ephemeral {
            continue;
        }
        match runner.inspect(&h.id) {
            Ok(Agent::Archived | Agent::NotFound) => {
                leases::vacate(conn, &h.key, &at)?;
                n += 1;
            }
            Ok(Agent::Live) => {}
            Err(e) if strict => return Err(e),
            Err(_) => break,
        }
    }
    Ok(n)
}

fn kind_of(roster: &Roster, role: &str) -> Kind {
    roster.roles.get(role).map_or(Kind::Perennial, |r| r.kind)
}

/// G-03: `list`, `resolve` and `set` do not vacate the lease of an archived child: the `tick`
/// reads `active` leases, so a vacated one would give no `stopped-no-report` row (MSG-5) and no
/// `vacant` alarm (LIF-7). Only `sweep` and `tick` end it.
fn open_swept(ctx: &Ctx, _roster: &Roster) -> Res<rusqlite::Connection> {
    holders::open(&ctx.home)
}

/// What the match on (holders, entry) decided: an id to print, or a drift from the match.
enum Decision {
    Id(String),
    Drift(Fail),
}

fn decide(
    home: &std::path::Path,
    runner: &dyn Runner,
    key: &Key,
    entry: Option<&holders::Holder>,
) -> Res<Decision> {
    let holders = runner.list(&key.labels())?;
    let drift = |m: String| {
        Ok(Decision::Drift(Fail {
            code: DRIFT,
            msg: m,
        }))
    };
    match (holders.as_slice(), entry) {
        ([], None) => refuse_cmd(
            home,
            "resolve",
            "LSE-1",
            format!("no live holder for {key}"),
            &format!("rolekit set {key} <id> --name N --desc D"),
            None,
        ),
        ([], Some(e)) => match runner.inspect(&e.id)? {
            Agent::Live => drift(format!(
                "drift: state says {} holds {key}, but no live session carries its label (a retire stopped half way?). repair: rolekit retire {key}",
                e.id
            )),
            Agent::Archived | Agent::NotFound => refuse_cmd(
                home,
                "resolve",
                "LSE-1",
                format!(
                    "no live holder for {key} (holder {} is archived or gone)",
                    e.id
                ),
                &format!("rolekit set {key} <id> --name N --desc D"),
                Some(&e.scope),
            ),
        },
        ([_, _, ..], _) => refuse_cmd(
            home,
            "resolve",
            "LSE-1",
            format!("two live holders for {key}: {}", holders.join(", ")),
            &format!("rolekit retire {key}"),
            entry.map(|e| e.scope.as_str()),
        ),
        ([id], Some(e)) if e.id == *id => match runner.inspect(id)? {
            Agent::Live => Ok(Decision::Id(id.clone())),
            other => drift(format!(
                "drift: label holder {id} for {key} is {other:?}. repair: rolekit retire {key}"
            )),
        },
        ([id], Some(e)) => drift(format!(
            "drift: state says {} holds {key}, but the label is on {id}. repair: rolekit retire {key}, then rolekit set {key} <id> --name N --desc D",
            e.id
        )),
        ([id], None) => drift(format!(
            "drift: {id} carries the label for {key} but the state has no entry. repair: rolekit retire {key}, then rolekit set {key} {id} --name N --desc D"
        )),
    }
}

fn resolve(ctx: &Ctx, roster: &Roster, a: Args) -> Res<()> {
    // STO-5 and R1: a session never reads a session id. Only the operator resolves.
    if std::env::var("ROLEKIT_SESSION").is_ok_and(|s| !s.is_empty()) {
        return refuse_cmd(
            &ctx.home,
            "resolve",
            "STO-5",
            "a session does not read a session id",
            "rolekit report --status <STATE> --payload <PATH>",
            None,
        );
    }
    let (key, _) = checked_key(&ctx.home, "resolve", roster, &a.pos[0])?;
    let conn = open_swept(ctx, roster)?;
    let skey = key.to_string();
    let d = match decide(
        &ctx.home,
        ctx.runner,
        &key,
        holders::active_of(&conn, &skey)?.as_ref(),
    )? {
        // A drift may be a set or retire in flight: decide once more on a fresh read.
        Decision::Drift(first) => {
            match decide(
                &ctx.home,
                ctx.runner,
                &key,
                holders::active_of(&conn, &skey)?.as_ref(),
            ) {
                Ok(d) => d,
                Err(e) if e.code == DRIFT => Decision::Drift(first),
                Err(e) => return Err(e),
            }
        }
        d => d,
    };
    match d {
        Decision::Id(id) => {
            println!("{id}");
            Ok(())
        }
        Decision::Drift(f) => Err(f),
    }
}

fn set(ctx: &Ctx, roster: &Roster, a: Args) -> Res<()> {
    let (raw, id) = (&a.pos[0], &a.pos[1]);
    let (Some(name), Some(desc)) = (a.name.clone(), a.desc.clone()) else {
        unreachable!("parse_cmd checked")
    };
    let scope = a.scope.as_deref().unwrap_or(crate::wiring::SET_SCOPE);
    if scope.is_empty() {
        return refuse_cmd(
            &ctx.home,
            "set",
            "STO-2",
            "scope must not be empty",
            "rolekit set <key> <id> --name N --desc D --scope <SCOPE>",
            None,
        );
    }
    let (key, _kind) = checked_key(&ctx.home, "set", roster, raw)?;
    let skey = key.to_string();
    let conn = open_swept(ctx, roster)?;

    if let Some(other) = holders::active_of_session(&conn, id)?
        && other.key != skey
    {
        return refuse_cmd(
            &ctx.home,
            "set",
            "LSE-1",
            format!(
                "session {id} already holds {} (one session, one key)",
                other.key
            ),
            &format!("rolekit retire {}", other.key),
            Some(scope),
        );
    }
    // A session that already carries the label (spawned for this key) may take the lease.
    let live: Vec<String> = ctx
        .runner
        .list(&key.labels())?
        .into_iter()
        .filter(|x| x != id)
        .collect();
    if !live.is_empty() {
        return refuse_cmd(
            &ctx.home,
            "set",
            "LSE-1",
            format!("{skey} has a live holder: {}", live.join(", ")),
            &format!("rolekit retire {skey}"),
            Some(scope),
        );
    }
    if let Some(e) = holders::active_of(&conn, &skey)? {
        match ctx.runner.inspect(&e.id)? {
            Agent::Live => {
                return refuse_cmd(
                    &ctx.home,
                    "set",
                    "LSE-1",
                    format!("{skey} has a live lease holder: {}", e.id),
                    &format!("rolekit retire {skey}"),
                    Some(scope),
                );
            }
            Agent::Archived | Agent::NotFound => {
                leases::vacate(&conn, &skey, &clock::now()?)?;
            }
        }
    }
    match ctx.runner.inspect(id)? {
        Agent::Live => {}
        other => {
            return fail(
                DRIFT,
                format!("session {id} is {other:?}: cannot hold {skey}"),
            );
        }
    }

    let at = clock::now()?;
    // The lease first (one `active` lease for each key decides a race), the label second.
    let lease = leases::bind(
        &conn,
        &leases::Bind {
            role_key: &skey,
            session_id: id,
            spawned_by_role: a.parent.as_deref(),
            reply_to_role: a.parent.as_deref(),
            scope,
        },
        &at,
    )?;
    holders::insert(&conn, &skey, lease.generation, &name, &desc, &at, scope)?;
    let mut labels = key.labels();
    labels.push(format!("scope={scope}"));
    if let Err(e) = ctx.runner.labels(id, &labels) {
        // Roll the lease back: the key is free again. A failed rollback is reported, too.
        let rb = leases::vacate(&conn, &skey, &clock::now()?)
            .and_then(|_| holders::remove(&conn, &skey, lease.generation));
        let extra = rb
            .err()
            .map(|r| format!("; rollback also failed: {r}"))
            .unwrap_or_default();
        return fail(e.code, format!("{}{extra}", e.msg));
    }
    Ok(())
}

fn retire(ctx: &Ctx, roster: &Roster, a: Args) -> Res<()> {
    let arg = a.pos[0].clone();
    // VRB-3 and KEY-5: a session id is never a valid target.
    if key::is_agent_id(&arg) {
        return refuse_cmd(
            &ctx.home,
            "retire",
            "VRB-3",
            "a session id is not a valid target (KEY-5)",
            "rolekit retire <ROLE_KEY>",
            None,
        );
    }
    let conn = holders::open(&ctx.home)?;
    // A role in the roster must pass the shape check: `retire project-manager` would
    // otherwise match every area. A role missing from the roster may still be retired.
    let parsed = match key::parse(&arg) {
        Ok(k) => k,
        Err(e) => {
            let req = if e.contains("KEY-3") {
                "KEY-3"
            } else if e.contains("KEY-2") {
                "KEY-2"
            } else {
                "KEY-1"
            };
            record_refused(&ctx.home, "retire", req, None);
            return fail(ROSTER, e);
        }
    };
    if roster.roles.contains_key(&parsed.role) {
        checked_key(&ctx.home, "retire", roster, &arg)?;
    }
    let skey = parsed.to_string();
    let key = key::parse(&skey).expect("stored keys parse");

    // Every live session that carries the key's label, plus the lease holder if it is still live.
    let mut targets = ctx.runner.list(&key.labels())?;
    let entry_id = holders::active_of(&conn, &skey)?.map(|h| h.id);
    if let Some(id) = &entry_id
        && !targets.contains(id)
        && ctx.runner.inspect(id)? == Agent::Live
    {
        targets.push(id.clone());
    }
    if targets.is_empty() && entry_id.is_none() {
        return refuse_cmd(
            &ctx.home,
            "retire",
            "LSE-1",
            format!("no holder for {skey}"),
            "rolekit list",
            None,
        );
    }
    let retired = [format!("role={skey}-retired")];
    for id in &targets {
        ctx.runner.labels(id, &retired)?; // label first
    }
    leases::retire(&conn, &skey, &clock::now()?)?; // lease second
    Ok(())
}

fn status_of(runner: &dyn Runner, id: &str, down: &mut bool) -> &'static str {
    if *down {
        return "error";
    }
    match runner.inspect(id) {
        Ok(Agent::Live) => "live",
        Ok(Agent::Archived) => "archived",
        Ok(Agent::NotFound) => "gone",
        Err(_) => {
            *down = true;
            "error"
        }
    }
}

fn list(ctx: &Ctx, roster: &Roster, a: Args) -> Res<()> {
    // STO-5: a session never reads holder session ids or cross-scope leases.
    if std::env::var("ROLEKIT_SESSION").is_ok_and(|s| !s.is_empty()) {
        return refuse_cmd(
            &ctx.home,
            "list",
            "STO-5",
            "a session does not list holder session ids",
            "rolekit pending",
            None,
        );
    }
    let conn = open_swept(ctx, roster)?;
    let mut down = false;
    let rows: Vec<_> = holders::active(&conn)?
        .into_iter()
        .map(|h| {
            let role = h.key.split('+').next().unwrap_or(&h.key).to_string();
            let status = status_of(ctx.runner, &h.id, &mut down);
            let known = roster.roles.contains_key(&role);
            let kind = kind_of(roster, &role);
            (h, status, known, kind)
        })
        .collect();
    let history = if a.all {
        holders::history(&conn)?
    } else {
        vec![]
    };
    if a.json {
        let entries: Vec<_> = rows
            .iter()
            .map(|(h, s, in_roster, kind)| {
                json!({"key": h.key, "id": h.id, "scope": h.scope, "name": h.name, "desc": h.desc,
                       "kind": kind, "set_at": h.set_at, "status": s, "in_roster": in_roster})
            })
            .collect();
        let mut out = json!({ "entries": entries });
        if a.all {
            let hist: Vec<_> = history
                .iter()
                .map(|h| {
                    json!({"key": h.key, "id": h.id, "scope": h.scope, "name": h.name, "desc": h.desc,
                           "set_at": h.set_at, "retired_at": h.changed_at})
                })
                .collect();
            out["history"] = json!(hist);
        }
        println!("{}", serde_json::to_string_pretty(&out).expect("json"));
        return Ok(());
    }
    for (h, s, in_roster, _) in &rows {
        let flag = if *in_roster { "" } else { " not-in-roster" };
        println!("{:<36} {s}{flag:<15} {}  {}", h.key, h.id, h.name);
    }
    if a.all {
        println!("history:");
        for h in &history {
            println!(
                "  {:<36} {}  {}  retired {}",
                h.key, h.id, h.name, h.changed_at
            );
        }
    }
    Ok(())
}

fn whoami(ctx: &Ctx) -> Res<()> {
    let id = std::env::var("ROLEKIT_SESSION").unwrap_or_default();
    if id.is_empty() {
        return refuse_cmd(
            &ctx.home,
            "whoami",
            "GEN-6",
            "ROLEKIT_SESSION is not set",
            "ROLEKIT_SESSION=<id> rolekit whoami",
            None,
        );
    }
    let conn = holders::open(&ctx.home)?;
    match holders::active_of_session(&conn, &id)? {
        Some(h) if !h.name.is_empty() => {
            println!("key: {}\nname: {}\ndesc: {}", h.key, h.name, h.desc);
            Ok(())
        }
        Some(h) => {
            println!("{}", h.key);
            Ok(())
        }
        None => refuse_cmd(
            &ctx.home,
            "whoami",
            "LSE-1",
            "no active lease holds this session",
            "rolekit list",
            None,
        ),
    }
}

fn sweep(ctx: &Ctx, roster: &Roster) -> Res<()> {
    let conn = holders::open(&ctx.home)?;
    let n = sweep_ephemeral(ctx.runner, &conn, roster, true)?;
    println!("swept {n}");
    Ok(())
}
