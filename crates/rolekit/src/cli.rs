//! Command dispatch: resolve, set, retire, list, whoami, sweep. The guard runs first, except for
//! `--help` and `--version`.
use crate::clock;
use crate::error::{DRIFT, Fail, MANY, NONE, OK, ROSTER, Res, USAGE, fail};
use crate::guard;
use crate::key::{self, Key};
use crate::mon_cli;
use crate::runner::{self, Agent, Runner};
use crate::state::{Entry, Kind, Roster, State};
use crate::store::Store;
use serde_json::json;
use std::path::PathBuf;

const USAGE_TEXT: &str = "usage: rolekit <command>
  resolve <key>                        print the id of the live holder
  set <key> <id> --name N --desc D     record a holder (refuses a live holder)
  retire <key|id>                      free the key (label first, then state)
  list [--all] [--json]                entries with live status
  whoami                               the caller's key (from ROLEKIT_SESSION)
  sweep                                drop archived or gone ephemeral entries
  report ask answer escalate delegate pending ack send deliver status drill decided approval door   ledger verbs
  drill <name>                         blind-reader lost-reply replace-holder spawn-gates closed-pool adapter desk-flood door-replay
  build [--check] [--root DIR]         generate role prompts and the PROTOCOL.md roster block
key: <role> | <role>+<area> (ephemeral roles: <role>+<task name>)
  desk <view|audit-sample> --scope S   owner desk view or weekly audit sample
  drill desk-flood --steps 6-8          offline executor-lane drill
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
    let at = clock::rfc3339(now);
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
        // The desk-exec drill has steps 6-8 only: `drill desk-flood` runs them.
        DrillOwner::DeskExec => {
            let all = ["desk-flood", "--steps", "6-8"].map(String::from);
            let args = if rest.len() == 1 { &all[..] } else { rest };
            crate::desk_executor::dispatch("drill", args, home)
                .unwrap_or_else(|| fail(USAGE, "usage: rolekit drill desk-flood [--steps 6-8]"))
                .map(|()| OK)
        }
        DrillOwner::Triage => crate::triage::cli::drill_bad_summarizer().map(|()| OK),
    }
}

fn usage() -> String {
    USAGE_TEXT.replacen("\nkey:", &format!("\n{}\nkey:", mon_cli::USAGE_TEXT), 1)
}

pub fn main(args: Vec<String>) -> i32 {
    match run(&args) {
        Ok(code) => code,
        Err(Fail { code, msg }) => {
            eprintln!("rolekit: {msg}");
            code
        }
    }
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
    if cmd == "rotate" || cmd == "archive" {
        let runner = runner::from_env(&home)?;
        return crate::wiring_lifecycle::run_verb(cmd, rest, &home, runner.as_ref());
    }
    if let Some(result) = crate::receipt::cli::dispatch(cmd, rest, &home) {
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
        "sweep" => sweep(&ctx),
        _ => unreachable!("parse_cmd refuses unknown commands"),
    }
    .map(|()| OK)
}

struct Ctx<'a> {
    home: PathBuf,
    runner: &'a dyn Runner,
}

/// Flags and positionals per command. Exit 64 for anything else.
fn parse_cmd(cmd: &str, rest: &[String]) -> Res<Args> {
    let (value_flags, bool_flags, npos): (&[&str], &[&str], usize) = match cmd {
        "resolve" | "retire" => (&[], &[], 1),
        "set" => (&["--name", "--desc"], &[], 2),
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
                usage(),
                a.pos.len()
            ),
        );
    }
    if cmd == "set" {
        if a.name.is_none() || a.desc.is_none() {
            return fail(USAGE, "rolekit set needs --name and --desc");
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
    all: bool,
    json: bool,
}

fn parse_args(rest: &[String], value_flags: &[&str], bool_flags: &[&str]) -> Res<Args> {
    let mut a = Args {
        pos: vec![],
        name: None,
        desc: None,
        all: false,
        json: false,
    };
    let mut it = rest.iter();
    while let Some(x) = it.next() {
        match x.as_str() {
            f @ ("--name" | "--desc") if value_flags.contains(&f) => {
                let Some(v) = it.next() else {
                    return fail(USAGE, format!("{f} needs a value"));
                };
                if f == "--name" {
                    a.name = Some(v.clone())
                } else {
                    a.desc = Some(v.clone())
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
fn checked_key(roster: &Roster, s: &str) -> Res<(Key, Kind)> {
    let key = key::parse(s).or_else(|e| fail(ROSTER, e))?;
    let Some(role) = roster.roles.get(&key.role) else {
        return fail(
            ROSTER,
            format!("refused KEY-4: role {:?} is not in the roster", key.role),
        );
    };
    if role.area_required == Some(true) && key.area.is_none() {
        return fail(
            ROSTER,
            format!("{} needs an area: use {}+<area>", key.role, key.role),
        );
    }
    if role.area_required == Some(false) && key.area.is_some() {
        return fail(
            ROSTER,
            format!("{} takes no area: use {}", key.role, key.role),
        );
    }
    // An ephemeral role names its task as the area: `task-worker+fix-race`.
    if role.kind == Kind::Ephemeral && key.area.is_none() {
        return fail(
            ROSTER,
            format!("{} is ephemeral: use {}+<task name>", key.role, key.role),
        );
    }
    Ok((key, role.kind))
}

/// Ephemeral entries whose session is archived or gone move to history. `strict` turns a runner
/// error into a failure; otherwise the entry stays and the next run retries.
fn sweep_ephemeral(runner: &dyn Runner, st: &mut State, strict: bool) -> Res<usize> {
    let keys: Vec<String> = st
        .entries
        .iter()
        .filter(|(_, e)| e.kind == Kind::Ephemeral)
        .map(|(k, _)| k.clone())
        .collect();
    let at = clock::now()?;
    let mut n = 0;
    for k in keys {
        match runner.inspect(&st.entries[&k].id) {
            Ok(Agent::Archived | Agent::NotFound) => {
                st.retire(&k, &at);
                n += 1;
            }
            Ok(Agent::Live) => {}
            Err(e) if strict => return Err(e),
            Err(_) => break,
        }
    }
    Ok(n)
}

fn locked_state(ctx: &Ctx) -> Res<(Store, State)> {
    let store = Store::locked(&ctx.home)?;
    let mut st = store.load()?;
    if sweep_ephemeral(ctx.runner, &mut st, false)? > 0 {
        store.save(&st)?;
    }
    Ok((store, st))
}

/// What the match on (holders, entry) decided: an id to print, or a drift from the match.
enum Decision {
    Id(String),
    Drift(Fail),
}

fn decide(runner: &dyn Runner, key: &Key, st: &State) -> Res<Decision> {
    let holders = runner.list(&key.labels())?;
    let entry = st.entries.get(&key.to_string());
    let drift = |m: String| {
        Ok(Decision::Drift(Fail {
            code: DRIFT,
            msg: m,
        }))
    };
    match (holders.as_slice(), entry) {
        ([], None) => fail(NONE, format!("no live holder: {key}")),
        ([], Some(e)) => match runner.inspect(&e.id)? {
            Agent::Live => drift(format!(
                "drift: state says {} holds {key}, but no live session carries its label (a retire stopped half way?). repair: rolekit retire {key}",
                e.id
            )),
            Agent::Archived | Agent::NotFound => fail(
                NONE,
                format!(
                    "no live holder: {key} (holder {} is archived or gone)",
                    e.id
                ),
            ),
        },
        ([_, _, ..], _) => fail(
            MANY,
            format!("two live holders for {key}: {}", holders.join(", ")),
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
    let (key, _) = checked_key(roster, &a.pos[0])?;
    // A read: no exclusive lock unless a sweep is due.
    let st = Store::shared(&ctx.home)?.load()?;
    let (_store, st) = if st.entries.values().any(|e| e.kind == Kind::Ephemeral) {
        let (store, st) = locked_state(ctx)?;
        (Some(store), st)
    } else {
        (None, st)
    };
    let locked = _store.is_some();
    let d = match decide(ctx.runner, &key, &st)? {
        // A drift may be a set or retire in flight: decide once more under the lock, which waits
        // for that writer. When the first pass already held the lock, it saw a settled state.
        Decision::Drift(first) if !locked => {
            let (_store, st) = locked_state(ctx)?;
            match decide(ctx.runner, &key, &st) {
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
    let (key, kind) = checked_key(roster, raw)?;
    let skey = key.to_string();
    crate::wiring::refuse_live_lease(&ctx.home, ctx.runner, &skey, id)?;
    let (store, mut st) = locked_state(ctx)?;

    if let Some(other) = st.key_of(id)
        && other != skey
    {
        return fail(
            MANY,
            format!(
                "session {id} already holds {other}. rolekit retire {other} first (one session, one key)"
            ),
        );
    }
    let holders = ctx.runner.list(&key.labels())?;
    if !holders.is_empty() {
        return fail(
            MANY,
            format!(
                "{skey} has a live holder: {}. rolekit retire {skey} first",
                holders.join(", ")
            ),
        );
    }
    if let Some(e) = st.entries.get(&skey) {
        match ctx.runner.inspect(&e.id)? {
            Agent::Live => {
                return fail(
                    MANY,
                    format!(
                        "{skey} has a live holder in the state: {}. rolekit retire {skey} first",
                        e.id
                    ),
                );
            }
            Agent::Archived | Agent::NotFound => {
                st.retire(&skey, &clock::now()?);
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

    let before = store.load()?;
    st.entries.insert(
        skey.clone(),
        Entry {
            id: id.clone(),
            name,
            desc,
            set_at: clock::now()?,
            kind,
        },
    );
    store.save(&st)?; // entry first, label second
    if let Err(e) = ctx.runner.labels(id, &key.labels()) {
        // Roll back to the state on disk before this command. A failed rollback is reported, too.
        let rb = store.save(&before);
        let extra = rb
            .err()
            .map(|r| format!("; rollback also failed: {r}"))
            .unwrap_or_default();
        return fail(e.code, format!("{}{extra}", e.msg));
    }
    crate::wiring::bind_on_set(&ctx.home, &skey, id)
}

fn retire(ctx: &Ctx, roster: &Roster, a: Args) -> Res<()> {
    let arg = a.pos[0].clone();
    let store = Store::locked(&ctx.home)?;
    let mut st = store.load()?;
    let skey = if key::is_agent_id(&arg) {
        match st.key_of(&arg) {
            Some(k) => k.to_string(),
            None => return fail(NONE, format!("no entry holds session {arg}")),
        }
    } else {
        // A role in the roster must pass the shape check: `retire project-manager` would
        // otherwise match every area. A role missing from the roster may still be retired.
        let parsed = key::parse(&arg).or_else(|e| fail(ROSTER, e))?;
        if roster.roles.contains_key(&parsed.role) {
            checked_key(roster, &arg)?;
        }
        parsed.to_string()
    };
    let key = key::parse(&skey).expect("stored keys parse");

    // Every live session that carries the key's label, plus the entry's session if it is still live.
    let mut targets = ctx.runner.list(&key.labels())?;
    let entry_id = st.entries.get(&skey).map(|e| e.id.clone());
    if let Some(id) = &entry_id
        && !targets.contains(id)
        && ctx.runner.inspect(id)? == Agent::Live
    {
        targets.push(id.clone());
    }
    if targets.is_empty() && entry_id.is_none() {
        return fail(NONE, format!("no holder for {skey}"));
    }
    let retired = [format!("role={}-retired", key.role)];
    for id in &targets {
        ctx.runner.labels(id, &retired)?; // label first
    }
    if st.retire(&skey, &clock::now()?) {
        store.save(&st)?; // entry second
    }
    crate::wiring::retire_lease(&ctx.home, &skey)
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
    let (_store, st) = locked_state(ctx)?;
    let mut down = false;
    let rows: Vec<_> = st
        .entries
        .iter()
        .map(|(k, e)| {
            let role = k.split(['+', '/']).next().unwrap_or(k);
            (
                k,
                e,
                status_of(ctx.runner, &e.id, &mut down),
                roster.roles.contains_key(role),
            )
        })
        .collect();
    if a.json {
        let entries: Vec<_> = rows
            .iter()
            .map(|(k, e, s, in_roster)| {
                json!({"key": k, "id": e.id, "name": e.name, "desc": e.desc, "kind": e.kind,
                       "set_at": e.set_at, "status": s, "in_roster": in_roster})
            })
            .collect();
        let mut out = json!({ "entries": entries });
        if a.all {
            out["history"] = serde_json::to_value(&st.history).expect("history serializes");
        }
        println!("{}", serde_json::to_string_pretty(&out).expect("json"));
        return Ok(());
    }
    for (k, e, s, in_roster) in &rows {
        let flag = if *in_roster { "" } else { " not-in-roster" };
        println!("{k:<36} {s}{flag:<15} {}  {}", e.id, e.name);
    }
    if a.all {
        println!("history:");
        for h in &st.history {
            println!(
                "  {:<36} {}  {}  retired {}",
                h.key, h.entry.id, h.entry.name, h.retired_at
            );
        }
    }
    Ok(())
}

fn whoami(ctx: &Ctx) -> Res<()> {
    let id = std::env::var("ROLEKIT_SESSION").unwrap_or_default();
    if id.is_empty() {
        return fail(NONE, "ROLEKIT_SESSION is not set");
    }
    let st = Store::shared(&ctx.home)?.load()?;
    match st.entries.iter().find(|(_, e)| e.id == id) {
        Some((k, e)) => {
            println!("key: {k}\nname: {}\ndesc: {}", e.name, e.desc);
            Ok(())
        }
        None => match crate::wiring::lease_key_of(&ctx.home, &id)? {
            Some(k) => {
                println!("{k}");
                Ok(())
            }
            None => fail(NONE, format!("no entry holds session {id}")),
        },
    }
}

fn sweep(ctx: &Ctx) -> Res<()> {
    let store = Store::locked(&ctx.home)?;
    let mut st = store.load()?;
    let n = sweep_ephemeral(ctx.runner, &mut st, true)?;
    if n > 0 {
        store.save(&st)?;
    }
    println!("swept {n}");
    Ok(())
}
