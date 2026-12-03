//! CLI command handlers for Phase 4 (`spawn`, `pool`, `check`, `presets`, `drill`).
//!
//! Keeps shared `src/cli.rs` minimal by dispatching all Phase 4 subcommands here.
use crate::check::{
    GuardContext, GuardOutcome, TableDoorClassifier, check_pure, enforce_command, push_guard,
};
use crate::clock;
use crate::error::{ERR, OK, Res, USAGE, fail};
use crate::pools::{Pool, close_pool, list_pools, open_db, reopen_pool, upsert_pool};
use crate::presets::{DEFAULT_PROMPT_TIMEOUT_MINUTES, generate_all_presets, write_presets_to_dir};
use crate::runner;
use crate::spawn::admit::{SpawnRequest, admit_spawn};
use crate::spawn::drill::{run_drill_closed_pool, run_drill_spawn_gates};
use crate::spawn::spec::{Origin, SpawnRoster};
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

    let caller_session = std::env::var("ROLEKIT_SESSION")
        .ok()
        .filter(|s| !s.is_empty());
    let now_secs = clock::now_secs()?;
    let conn = open_db(home)?;
    let roster = SpawnRoster::load(home, roster_path.as_deref())?;
    let runner_box = runner::from_env(home)?;

    if let Some(line) = crate::desk::cli::spawn_gate(home, scope.as_deref(), now_secs)? {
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
                    updated_at: now,
                },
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
            close_pool(&conn, name, &until, &now)?;
            println!("pool {name} closed until {until}");
            Ok(OK)
        }
        "reopen" => {
            let Some(name) = args.first() else {
                return fail(USAGE, "rolekit pool reopen <name>");
            };
            reopen_pool(&conn, name, &now)?;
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
    let table = TableDoorClassifier::spec_default();
    if rest.first().map(|s| s.as_str()) == Some("push") {
        let mut repo =
            std::env::current_dir().or_else(|e| fail(ERR, format!("cannot read cwd: {e}")))?;
        let mut branch = String::from("feature");
        let mut force = false;
        let mut it = rest[1..].iter();
        while let Some(arg) = it.next() {
            match arg.as_str() {
                "--repo" => repo = PathBuf::from(next_val("--repo", &mut it)?),
                "--branch" => branch = next_val("--branch", &mut it)?.to_string(),
                "--force" => force = true,
                other => return fail(USAGE, format!("rolekit check push: unknown flag {other:?}")),
            }
        }
        let res = push_guard(&repo, &branch, force, &table)?;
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

    let mut sandbox_present = true;
    let mut enforce = false;
    let mut from_role = String::from("worker+a");
    let mut reply_to = String::from("pm+default");
    let mut scope = String::from("default");
    let mut pos: Vec<String> = Vec::new();

    let mut it = rest.iter();
    while let Some(arg) = it.next() {
        if pos.is_empty() {
            match arg.as_str() {
                "--no-sandbox" => {
                    sandbox_present = false;
                    continue;
                }
                "--enforce" => {
                    enforce = true;
                    continue;
                }
                "--from-role" => {
                    from_role = next_val("--from-role", &mut it)?.to_string();
                    continue;
                }
                "--reply-to" => {
                    reply_to = next_val("--reply-to", &mut it)?.to_string();
                    continue;
                }
                "--scope" => {
                    scope = next_val("--scope", &mut it)?.to_string();
                    continue;
                }
                _ => {}
            }
        }
        pos.push(arg.clone());
    }

    let Some((verb, args)) = pos.split_first() else {
        return fail(
            USAGE,
            "usage: rolekit check [--no-sandbox] <verb> [args...]",
        );
    };

    if !enforce {
        // GRD-1: pure function, zero disk/DB writes.
        let decision = check_pure(&table, verb, args, sandbox_present);
        println!("{}", decision.format_line());
        return Ok(if decision.is_allowed() { OK } else { REFUSED });
    }

    // GRD-2: runtime guard that denies one-way commands and opens one WAIT row.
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
    let table = TableDoorClassifier::spec_default();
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
    let Some(session) = std::env::var("ROLEKIT_SESSION")
        .ok()
        .filter(|s| !s.is_empty())
    else {
        return fail(USAGE, "rolekit guard needs ROLEKIT_SESSION (the caller)");
    };
    let conn = open_db(home)?;
    let Some(lease) = crate::spawn::spec::get_active_lease_by_session(&conn, &session)? else {
        return fail(ERR, "LSE-3: the caller session holds no active lease");
    };
    let table = TableDoorClassifier::spec_default();
    let ctx = GuardContext {
        from_role: lease.role_key,
        reply_to_role: lease.reply_to_role,
        scope: lease.scope,
        generation: lease.generation,
    };
    let now = clock::now()?;
    match enforce_command(
        &conn,
        &table,
        &ctx,
        &rest[0],
        &rest[1..],
        true,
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

/// Tick hook (PRE-2): `<home>/open-prompts.json` lists the permission prompts that stay open.
pub fn tick(home: &Path, now: &str) -> Res<Vec<String>> {
    let file = home.join("open-prompts.json");
    let text = match fs::read_to_string(&file) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
        Err(e) => return fail(ERR, format!("cannot read {}: {e}", file.display())),
    };
    let prompts: Vec<crate::presets::OpenPrompt> = serde_json::from_str(&text)
        .or_else(|e| fail(ERR, format!("invalid {}: {e}", file.display())))?;
    let conn = open_db(home)?;
    let now_secs = clock::parse_rfc3339(now).ok_or_else(|| crate::error::Fail {
        code: ERR,
        msg: format!("invalid clock {now:?}"),
    })?;
    let made = crate::presets::check_open_prompts(
        &conn,
        &prompts,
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
