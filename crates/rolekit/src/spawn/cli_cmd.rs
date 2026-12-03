//! CLI command handlers for Phase 4 (`spawn`, `pool`, `check`, `presets`, `drill`).
//!
//! Keeps shared `src/cli.rs` minimal by dispatching all Phase 4 subcommands here.
use crate::check::{
    GuardContext, GuardOutcome, TableDoorClassifier, check_pure, enforce_command,
    map_command_to_effector, push_guard,
};
use crate::clock;
use crate::door::{RealDoor, branch_of, load_door_table};
use crate::error::{ERR, OK, Res, USAGE, fail, refuse_why};
use crate::pools::{
    Pool, append_event, close_pool, get_pool, list_pools, open_db, reopen_pool, upsert_pool,
};
use crate::presets::{
    DEFAULT_PROMPT_TIMEOUT_MINUTES, check_runner_prompts, generate_all_presets,
    write_presets_to_dir,
};
use crate::runner;
use crate::spawn::admit::{SpawnRequest, admit_spawn};
use crate::spawn::drill::{run_drill_closed_pool, run_drill_spawn_gates};
use crate::spawn::spec::{Origin, SpawnRoster};
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

pub const REFUSED: i32 = 2;

pub fn handles(cmd: &str) -> bool {
    matches!(
        cmd,
        "spawn" | "pool" | "check" | "presets" | "preset" | "guard" | "push-guard" | "drill"
    )
}

pub fn dispatch(cmd: &str, rest: &[String], home: &Path) -> Res<i32> {
    match cmd {
        "spawn" => cmd_spawn(rest, home),
        "pool" => cmd_pool(rest, home),
        "check" => cmd_check(rest, home),
        "presets" | "preset" => cmd_presets(rest, home),
        "guard" => cmd_guard(rest, home),
        "push-guard" => cmd_check(&[&["push".to_string()], rest].concat(), home),
        "drill" => cmd_drill(rest, home),
        _ => fail(USAGE, format!("unknown command {cmd:?}")),
    }
}

fn next_val<'a>(flag: &str, it: &mut std::slice::Iter<'a, String>) -> Res<&'a str> {
    it.next()
        .map(|s| s.as_str())
        .ok_or_else(|| crate::error::Fail {
            code: USAGE,
            msg: format!("{flag} requires a value"),
        })
}

fn env_session() -> Option<String> {
    std::env::var("ROLEKIT_SESSION")
        .ok()
        .filter(|s| !s.is_empty())
}

struct ActiveLeaseInfo {
    role_key: String,
    generation: i64,
    reply_to_role: Option<String>,
    scope: String,
}

fn lookup_active_lease(conn: &Connection, sid: &str) -> Res<Option<ActiveLeaseInfo>> {
    conn.query_row(
        "SELECT role_key, generation, reply_to_role, scope
         FROM leases
         WHERE holder_session_id = ?1 AND state = 'active'
         LIMIT 1",
        params![sid],
        |r| {
            Ok(ActiveLeaseInfo {
                role_key: r.get(0)?,
                generation: r.get(1)?,
                reply_to_role: r.get(2)?,
                scope: r.get(3)?,
            })
        },
    )
    .optional()
    .or_else(|e| fail(ERR, format!("query active lease failed: {e}")))
}

/// If `verb == "git"` and args begin with `-C <dir>`, return `<dir>`, else current directory.
fn command_target_dir(verb: &str, args: &[String]) -> PathBuf {
    if verb == "git"
        && args.first().map(String::as_str) == Some("-C")
        && let Some(dir) = args.get(1)
    {
        return PathBuf::from(dir);
    }
    std::env::current_dir().unwrap_or_default()
}

/// Compute whether the real sandbox required by `(verb, args)` exists (F-41, DOOR-3).
fn real_sandbox_present(
    table: &TableDoorClassifier,
    verb: &str,
    args: &[String],
    home: &Path,
    session: Option<String>,
    now_secs: Option<i64>,
) -> bool {
    let effector = map_command_to_effector(table, verb, args);
    let Some(door_table) = table.door_table() else {
        return false;
    };
    let Some(row) = door_table.get(&effector) else {
        return false;
    };
    if row.door != rolekit_door::Door::TwoWay {
        return false;
    }
    let Some(sb) = row.sandbox else {
        return false;
    };
    let target_dir = command_target_dir(verb, args);
    let real = RealDoor::for_context(
        target_dir,
        Some(home.to_path_buf()),
        session,
        now_secs,
        door_table.clone(),
    );
    real.sandbox_met_for(&effector, sb)
}

fn cmd_spawn(rest: &[String], home: &Path) -> Res<i32> {
    let mut role: Option<String> = None;
    let mut scope: Option<String> = None;
    let mut pool: Option<String> = None;
    let mut brief_path: Option<PathBuf> = None;
    let mut origin_path: Option<PathBuf> = None;
    let mut roster_path: Option<PathBuf> = None;
    let mut re: Option<i64> = None;

    let mut it = rest.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--role" => role = Some(next_val("--role", &mut it)?.to_string()),
            "--re" => {
                let v = next_val("--re", &mut it)?;
                re = Some(v.parse().or_else(|_| {
                    fail(
                        USAGE,
                        format!("rolekit spawn: --re needs a row id, got {v:?}"),
                    )
                })?);
            }
            "--scope" => scope = Some(next_val("--scope", &mut it)?.to_string()),
            "--pool" => pool = Some(next_val("--pool", &mut it)?.to_string()),
            "--brief" => brief_path = Some(PathBuf::from(next_val("--brief", &mut it)?)),
            "--origin" => origin_path = Some(PathBuf::from(next_val("--origin", &mut it)?)),
            "--roster" => roster_path = Some(PathBuf::from(next_val("--roster", &mut it)?)),
            other => return fail(USAGE, format!("rolekit spawn: unknown argument {other:?}")),
        }
    }

    let Some(role_key) = role else {
        return fail(USAGE, "rolekit spawn requires --role <ROLE_KEY>");
    };

    let caller_session = env_session();
    let now_secs = clock::now_secs()?;
    let conn = open_db(home)?;

    // F-44: a session must never supply its own policy file via `--roster`.
    if caller_session.is_some() && roster_path.is_some() {
        let ev_scope = caller_session
            .as_deref()
            .and_then(|sid| lookup_active_lease(&conn, sid).ok().flatten())
            .map(|l| l.scope)
            .unwrap_or_else(|| "default".to_string());
        let _ = append_event(
            &conn,
            &ev_scope,
            "refused",
            "spawn",
            "SPN-1: session passed --roster",
            &clock::rfc3339(now_secs),
        );
        return refuse_why(
            "SPN-1",
            "a session may not pass --roster; policy comes from ROLEKIT_HOME",
            "rolekit spawn --role <ROLE_KEY>",
        );
    }

    let brief_text = match brief_path {
        Some(p) => fs::read_to_string(&p)
            .or_else(|e| fail(ERR, format!("cannot read brief {}: {e}", p.display())))?,
        None => String::new(),
    };
    let operator_origin: Option<Origin> = match origin_path {
        Some(p) => {
            let text = fs::read_to_string(&p)
                .or_else(|e| fail(ERR, format!("cannot read origin {}: {e}", p.display())))?;
            Some(
                serde_json::from_str(&text)
                    .or_else(|e| fail(ERR, format!("invalid origin json {}: {e}", p.display())))?,
            )
        }
        None => None,
    };

    let roster = SpawnRoster::load(home, roster_path.as_deref())?;
    let runner_box = runner::from_env(home)?;

    // F-51: resolve the caller lease scope for `spawn_gate` so a session with no `--scope` flag
    // is checked against its own scope, never against another client's overflow.
    let gate_scope: Option<Option<String>> = match caller_session.as_deref() {
        Some(sid) => lookup_active_lease(&conn, sid)?.map(|l| Some(l.scope)),
        None => Some(scope.clone()),
    };
    if let Some(effective) = gate_scope
        && let Some(line) = crate::desk::cli::spawn_gate(home, effective.as_deref(), now_secs)?
    {
        println!("{line}");
        return Ok(REFUSED);
    }

    let req = SpawnRequest {
        role_key,
        caller_session,
        scope,
        pool,
        brief_text,
        operator_origin,
        re,
        now_secs,
        briefs_dir: home.join("briefs"),
    };

    match admit_spawn(&conn, runner_box.as_ref(), &roster, &req)? {
        Ok(acc) => {
            println!(
                "spawned {} session={} pool={} brief={}",
                acc.role_key,
                acc.session_id,
                acc.pool_name,
                acc.brief_path.display()
            );
            println!("labels: {}", acc.labels.join(" "));
            Ok(OK)
        }
        Err(refusal) => {
            println!("{}", refusal.format_line());
            Ok(REFUSED)
        }
    }
}

fn cmd_pool(rest: &[String], home: &Path) -> Res<i32> {
    let Some((sub, args)) = rest.split_first() else {
        return fail(USAGE, "usage: rolekit pool <upsert|close|reopen|list> ...");
    };
    let conn = open_db(home)?;
    let now = clock::now()?;

    // F-45 & F-01: mutating pool commands are operator-only (refuse when ROLEKIT_SESSION is set).
    if matches!(sub.as_str(), "upsert" | "close" | "reopen")
        && let Some(sid) = env_session()
    {
        let ev_scope = lookup_active_lease(&conn, &sid)
            .ok()
            .flatten()
            .map(|l| l.scope)
            .unwrap_or_else(|| "default".to_string());
        let _ = append_event(
            &conn,
            &ev_scope,
            "refused",
            "pool",
            &format!("GEN-6: session refused pool {sub}"),
            &now,
        );
        return refuse_why(
            "GEN-6",
            format!("pool {sub} is an operator-only command"),
            "rolekit pool list",
        );
    }

    match sub.as_str() {
        "upsert" => {
            let Some((name, flags)) = args.split_first() else {
                return fail(
                    USAGE,
                    "rolekit pool upsert <name> --provider <P> --scope <S> --allowed-scopes <S1,S2> --wip-limit <N>",
                );
            };
            let mut provider: Option<String> = None;
            let mut account = String::new();
            let mut scope: Option<String> = None;
            let mut allowed_scopes: Option<Vec<String>> = None;
            let mut closed_until: Option<String> = None;
            let mut wip_limit: Option<i64> = None;
            let mut active_wip: i64 = 0;

            let mut it = flags.iter();
            while let Some(arg) = it.next() {
                match arg.as_str() {
                    "--provider" => provider = Some(next_val("--provider", &mut it)?.to_string()),
                    "--account" => account = next_val("--account", &mut it)?.to_string(),
                    "--scope" => scope = Some(next_val("--scope", &mut it)?.to_string()),
                    "--allowed-scopes" => {
                        let raw = next_val("--allowed-scopes", &mut it)?;
                        allowed_scopes = Some(
                            raw.split(',')
                                .map(|s| s.trim().to_string())
                                .filter(|s| !s.is_empty())
                                .collect(),
                        );
                    }
                    "--closed-until" => {
                        closed_until = Some(next_val("--closed-until", &mut it)?.to_string())
                    }
                    "--wip-limit" => {
                        let v = next_val("--wip-limit", &mut it)?;
                        wip_limit = Some(
                            v.parse::<i64>()
                                .or_else(|_| fail(USAGE, format!("invalid --wip-limit {v:?}")))?,
                        );
                    }
                    "--active-wip" => {
                        let v = next_val("--active-wip", &mut it)?;
                        active_wip = v
                            .parse::<i64>()
                            .or_else(|_| fail(USAGE, format!("invalid --active-wip {v:?}")))?;
                    }
                    other => {
                        return fail(
                            USAGE,
                            format!("rolekit pool upsert: unknown flag {other:?}"),
                        );
                    }
                }
            }
            let Some(provider) = provider else {
                return fail(USAGE, "rolekit pool upsert requires --provider");
            };
            let Some(scope) = scope else {
                return fail(USAGE, "rolekit pool upsert requires --scope");
            };
            let Some(wip_limit) = wip_limit else {
                return fail(USAGE, "rolekit pool upsert requires --wip-limit");
            };
            let allowed_scopes = allowed_scopes.unwrap_or_else(|| vec![scope.clone()]);
            let ev_scope = scope.clone();
            upsert_pool(
                &conn,
                &Pool {
                    name: name.clone(),
                    provider,
                    account,
                    scope,
                    allowed_scopes,
                    closed_until,
                    wip_limit,
                    active_wip,
                    updated_at: now.clone(),
                },
            )?;
            // F-45 & F-04 (STO-3): record policy change in events.
            append_event(
                &conn,
                &ev_scope,
                "policy_change",
                &format!("pool:{name}"),
                &format!("pool upsert {name} wip_limit={wip_limit}"),
                &now,
            )?;
            println!("pool {name} saved");
            Ok(OK)
        }
        "close" => {
            let Some((name, flags)) = args.split_first() else {
                return fail(USAGE, "rolekit pool close <name> --until <RFC3339>");
            };
            let mut until: Option<String> = None;
            let mut it = flags.iter();
            while let Some(arg) = it.next() {
                match arg.as_str() {
                    "--until" => until = Some(next_val("--until", &mut it)?.to_string()),
                    other => {
                        return fail(USAGE, format!("rolekit pool close: unknown flag {other:?}"));
                    }
                }
            }
            let Some(until) = until else {
                return fail(USAGE, "rolekit pool close requires --until <RFC3339>");
            };
            let ev_scope = get_pool(&conn, name)?
                .map(|p| p.scope)
                .unwrap_or_else(|| "default".to_string());
            close_pool(&conn, name, &until, &now)?;
            append_event(
                &conn,
                &ev_scope,
                "policy_change",
                &format!("pool:{name}"),
                &format!("pool close {name} until {until}"),
                &now,
            )?;
            println!("pool {name} closed until {until}");
            Ok(OK)
        }
        "reopen" => {
            let Some(name) = args.first() else {
                return fail(USAGE, "rolekit pool reopen <name>");
            };
            let ev_scope = get_pool(&conn, name)?
                .map(|p| p.scope)
                .unwrap_or_else(|| "default".to_string());
            reopen_pool(&conn, name, &now)?;
            append_event(
                &conn,
                &ev_scope,
                "policy_change",
                &format!("pool:{name}"),
                &format!("pool reopen {name}"),
                &now,
            )?;
            println!("pool {name} reopened");
            Ok(OK)
        }
        "list" => {
            let json_mode = args.iter().any(|a| a == "--json");
            let pools = list_pools(&conn)?;
            if json_mode {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&pools).expect("pools serialize")
                );
            } else {
                for p in pools {
                    let closed = p.closed_until.as_deref().unwrap_or("open");
                    println!(
                        "{} provider={} scope={} wip={}/{} closed={}",
                        p.name, p.provider, p.scope, p.active_wip, p.wip_limit, closed
                    );
                }
            }
            Ok(OK)
        }
        other => fail(USAGE, format!("rolekit pool: unknown subcommand {other:?}")),
    }
}

fn cmd_check(rest: &[String], home: &Path) -> Res<i32> {
    let table = TableDoorClassifier::load_for_home(home)?;
    if rest.first().map(|s| s.as_str()) == Some("push") {
        let mut repo =
            std::env::current_dir().or_else(|e| fail(ERR, format!("cannot read cwd: {e}")))?;
        let mut branch: Option<String> = None;
        let mut force = false;
        let mut it = rest[1..].iter();
        while let Some(arg) = it.next() {
            match arg.as_str() {
                "--repo" => repo = PathBuf::from(next_val("--repo", &mut it)?),
                "--branch" => branch = Some(next_val("--branch", &mut it)?.to_string()),
                "--force" => force = true,
                other => return fail(USAGE, format!("rolekit check push: unknown flag {other:?}")),
            }
        }
        // F-42: never default to `"feature"`; inspect the repository's real HEAD branch and fail closed.
        let effective_branch = branch.unwrap_or_else(|| branch_of(&repo).unwrap_or_default());
        let res = push_guard(&repo, &effective_branch, force, &table)?;
        println!("{}", res.decision.format_line());
        for h in &res.leak_hits {
            println!("  {}:{} {}", h.file, h.line, h.kind);
        }
        return Ok(if res.decision.is_allowed() {
            OK
        } else {
            REFUSED
        });
    }

    let mut no_sandbox = false;
    let mut enforce = false;
    let mut saw_spoof_flag = false;
    let mut from_role = String::from("worker+a");
    let mut reply_to = String::from("pm+default");
    let mut scope = String::from("default");
    let mut pos: Vec<String> = Vec::new();

    let mut it = rest.iter();
    while let Some(arg) = it.next() {
        if pos.is_empty() {
            match arg.as_str() {
                "--no-sandbox" => {
                    no_sandbox = true;
                    continue;
                }
                "--enforce" => {
                    enforce = true;
                    saw_spoof_flag = true;
                    continue;
                }
                "--from-role" => {
                    from_role = next_val("--from-role", &mut it)?.to_string();
                    saw_spoof_flag = true;
                    continue;
                }
                "--reply-to" => {
                    reply_to = next_val("--reply-to", &mut it)?.to_string();
                    saw_spoof_flag = true;
                    continue;
                }
                "--scope" => {
                    scope = next_val("--scope", &mut it)?.to_string();
                    saw_spoof_flag = true;
                    continue;
                }
                _ => {}
            }
        }
        pos.push(arg.clone());
    }

    // F-40 (VRB-1, VRB-2): a session must never pass --enforce / --from-role / --reply-to / --scope.
    let caller_session = env_session();
    if caller_session.is_some() && saw_spoof_flag {
        return refuse_why(
            "VRB-1",
            "sessions may not pass --enforce, --from-role, --reply-to, or --scope to check",
            "rolekit guard <verb> [args...]",
        );
    }

    let Some((verb, args)) = pos.split_first() else {
        return fail(
            USAGE,
            "usage: rolekit check [--no-sandbox] <verb> [args...]",
        );
    };

    let now_secs = clock::now_secs().ok();
    let sandbox_present = if no_sandbox {
        false
    } else {
        real_sandbox_present(&table, verb, args, home, caller_session, now_secs)
    };

    if !enforce {
        // GRD-1: pure function, zero disk/DB writes.
        let decision = check_pure(&table, verb, args, sandbox_present);
        println!("{}", decision.format_line());
        return Ok(if decision.is_allowed() { OK } else { REFUSED });
    }

    // GRD-2 (operator only): runtime guard that denies one-way commands and opens one WAIT row.
    let conn = open_db(home)?;
    let now = clock::now()?;
    let ctx = GuardContext {
        from_role,
        reply_to_role: reply_to,
        scope,
        generation: 1,
    };
    match enforce_command(
        &conn,
        &table,
        &ctx,
        verb,
        args,
        sandbox_present,
        &now,
        &home.join("payloads"),
    )? {
        GuardOutcome::Allowed(d) => {
            println!("{}", d.format_line());
            Ok(OK)
        }
        GuardOutcome::DeniedWait { decision, wait } => {
            println!("{}", decision.format_line());
            for line in &wait.output_lines {
                println!("{line}");
            }
            Ok(REFUSED)
        }
        GuardOutcome::DeniedNoWait { decision } => {
            println!("{}", decision.format_line());
            Ok(REFUSED)
        }
    }
}

fn cmd_presets(rest: &[String], home: &Path) -> Res<i32> {
    let Some((sub, flags)) = rest.split_first() else {
        return fail(
            USAGE,
            "usage: rolekit presets generate [--out <DIR>] [--roster <JSON_PATH>] [--json]",
        );
    };
    if sub != "generate" {
        return fail(
            USAGE,
            format!(
                "rolekit presets: unknown subcommand {sub:?} (only 'generate' exists; install is owner-gated)"
            ),
        );
    }
    let mut out_dir: Option<PathBuf> = None;
    let mut roster_path: Option<PathBuf> = None;
    let mut json_stdout = false;
    let mut it = flags.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--out" => out_dir = Some(PathBuf::from(next_val("--out", &mut it)?)),
            "--roster" => roster_path = Some(PathBuf::from(next_val("--roster", &mut it)?)),
            "--json" => json_stdout = true,
            other => {
                return fail(
                    USAGE,
                    format!("rolekit presets generate: unknown flag {other:?}"),
                );
            }
        }
    }

    let roster = SpawnRoster::load(home, roster_path.as_deref())?;
    let mut role_effectors: BTreeMap<String, Option<Vec<String>>> = BTreeMap::new();
    for (role, spec) in &roster.roles {
        role_effectors.insert(role.clone(), spec.allowed_two_way.clone());
    }
    // F-47: load the single JSON door table for this home.
    let table = TableDoorClassifier::from_door_table(load_door_table(Some(home))?);
    let presets = generate_all_presets(&role_effectors, &table, DEFAULT_PROMPT_TIMEOUT_MINUTES);

    if json_stdout {
        println!(
            "{}",
            serde_json::to_string_pretty(&presets).expect("presets serialize")
        );
        return Ok(OK);
    }

    let target_dir = out_dir.unwrap_or_else(|| home.join("presets"));
    let written = write_presets_to_dir(&presets, &target_dir)?;
    for p in written {
        println!("generated {}", p.display());
    }
    Ok(OK)
}

fn cmd_drill(rest: &[String], home: &Path) -> Res<i32> {
    let Some(name) = rest.first() else {
        return fail(USAGE, "usage: rolekit drill <spawn-gates|closed-pool>");
    };
    let lines = match name.as_str() {
        "spawn-gates" => run_drill_spawn_gates(home)?,
        "closed-pool" => run_drill_closed_pool(home)?,
        other => return fail(USAGE, format!("unknown drill {other:?}")),
    };
    for line in lines {
        println!("{line}");
    }
    Ok(OK)
}

/// `rolekit guard <verb> [args...]`: the runtime guard for the calling session (GRD-2).
/// The caller comes from `ROLEKIT_SESSION`; a one-way command opens one WAIT row to its parent.
fn cmd_guard(rest: &[String], home: &Path) -> Res<i32> {
    if rest.is_empty() {
        return fail(USAGE, "usage: rolekit guard <verb> [args...]");
    }
    let Some(session) = env_session() else {
        return refuse_why(
            "GEN-6",
            "rolekit guard requires ROLEKIT_SESSION",
            "rolekit check <verb> [args...]",
        );
    };
    let conn = open_db(home)?;
    let Some(lease) = lookup_active_lease(&conn, &session)? else {
        // F-03: refusal exits 2 with requirement id and valid command.
        return refuse_why(
            "LSE-3",
            "the caller session holds no active lease",
            "rolekit set <role_key> <session_id> --name <name> --desc <desc>",
        );
    };
    let table = TableDoorClassifier::load_for_home(home)?;
    let ctx = GuardContext {
        from_role: lease.role_key,
        reply_to_role: lease
            .reply_to_role
            .unwrap_or_else(|| "operator".to_string()),
        scope: lease.scope,
        generation: lease.generation,
    };
    let now = clock::now()?;
    let now_secs = clock::parse_rfc3339(&now);
    // F-41: verify real sandbox state (branch, worktree, staging, etc.) instead of hardcoding true.
    let sandbox_present =
        real_sandbox_present(&table, &rest[0], &rest[1..], home, Some(session), now_secs);
    match enforce_command(
        &conn,
        &table,
        &ctx,
        &rest[0],
        &rest[1..],
        sandbox_present,
        &now,
        &home.join("payloads"),
    )? {
        GuardOutcome::Allowed(d) => {
            println!("{}", d.format_line());
            Ok(OK)
        }
        GuardOutcome::DeniedWait { decision, wait } => {
            println!("{}", decision.format_line());
            for line in &wait.output_lines {
                println!("{line}");
            }
            Ok(REFUSED)
        }
        GuardOutcome::DeniedNoWait { decision } => {
            println!("{}", decision.format_line());
            Ok(REFUSED)
        }
    }
}

/// Tick hook (PRE-2, F-46): queries the runner (`observe` + `inspect_detail`) against active leases
/// in SQLite. Never reads a hand-written `open-prompts.json` file.
pub fn tick(home: &Path, now: &str) -> Res<Vec<String>> {
    let conn = open_db(home)?;
    let now_secs = clock::parse_rfc3339(now).ok_or_else(|| crate::error::Fail {
        code: ERR,
        msg: format!("invalid clock {now:?}"),
    })?;
    let runner_box = runner::from_env(home)?;
    let made = check_runner_prompts(
        &conn,
        runner_box.as_ref(),
        home,
        now_secs,
        DEFAULT_PROMPT_TIMEOUT_MINUTES,
        &home.join("payloads"),
    )?;
    Ok(made
        .iter()
        .map(|r| {
            format!(
                "BLOCKED {} -> {}: {}",
                r.role_key, r.reply_to_role, r.exact_call
            )
        })
        .collect())
}
