//! Phase 4 offline drills: `rolekit drill spawn-gates` and `rolekit drill closed-pool`.
//!
//! Each drill runs offline against a sandbox directory inside `ROLEKIT_HOME`, the `fake` adapter,
//! and an injected clock (zero network, zero accounts, zero models).
use crate::clock;
use crate::error::{ERR, Res, fail};
use crate::pools::{Pool, close_pool, open_db, upsert_pool};
use crate::runner::{Fake, Runner};
use crate::spawn::admit::{FIXED_REPORT_LINE, SpawnRequest, admit_spawn};
use crate::spawn::spec::{LeaseRow, Origin, RoleSpec, SpawnRoster, insert_active_lease};
use rusqlite::params;
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

const DRILL_NOW: &str = "2026-01-31T12:00:00Z";
const CLOSED_UNTIL: &str = "2026-01-31T16:00:00Z";

fn reset_sandbox_dir(base: &Path, name: &str) -> Res<std::path::PathBuf> {
    let dir = base.join(name);
    if dir.exists() {
        fs::remove_dir_all(&dir).or_else(|e| {
            fail(
                ERR,
                format!("cannot reset drill dir {}: {e}", dir.display()),
            )
        })?;
    }
    fs::create_dir_all(&dir).or_else(|e| {
        fail(
            ERR,
            format!("cannot create drill dir {}: {e}", dir.display()),
        )
    })?;
    Ok(dir)
}

fn ensure_fake_runner_env() -> Res<()> {
    match std::env::var(crate::runner::RUNNER_VAR).as_deref() {
        Ok("fake") | Err(_) => Ok(()),
        Ok(other) => fail(
            ERR,
            format!("GEN-2: drills require the fake adapter, got {other:?}"),
        ),
    }
}

/// Drill 1 (`plans/phase-4-spawn.md`): `rolekit drill spawn-gates`
/// Steps 1..6 must be refused (exit 2, zero fake spawn calls); step 7 must succeed (exit 0)
/// with fixed report line, parent origin, and session labels `role`, `spawned_by_role`, `scope`.
pub fn run_drill_spawn_gates(home: &Path) -> Res<Vec<String>> {
    ensure_fake_runner_env()?;
    let sandbox = reset_sandbox_dir(home, "drill-spawn-gates")?;
    let conn = open_db(&sandbox)?;
    let fake = Fake::persisted(&sandbox)?;
    let briefs_dir = sandbox.join("briefs");
    let now_secs = clock::parse_rfc3339(DRILL_NOW).expect("valid drill clock");

    let mut roster = SpawnRoster::default_roster();

    // Add step-4 role: provider-b spec carrying a provider-a option (`thinking_budget`).
    let mut bad_opts = BTreeMap::new();
    bad_opts.insert("thinking_budget".into(), serde_json::json!(4096));
    roster.roles.insert(
        "worker-bad-opt".into(),
        RoleSpec {
            may_spawn: vec![],
            provider: "provider-b".into(),
            allowed_providers: vec!["provider-b".into()],
            model: "model-b1".into(),
            options: bad_opts,
            unattended: true,
            permission_preset: Some("worker".into()),
            allowed_two_way: None,
            scope: Some("client-a".into()),
            max_depth: None,
            pool: None,
            parent: None,
        },
    );

    // Add step-5 role: unattended role with NO permission preset.
    roster.roles.insert(
        "worker-no-preset".into(),
        RoleSpec {
            may_spawn: vec![],
            provider: "provider-a".into(),
            allowed_providers: vec!["provider-a".into()],
            model: "model-a1".into(),
            options: BTreeMap::new(),
            unattended: true,
            permission_preset: None,
            allowed_two_way: None,
            scope: Some("client-a".into()),
            max_depth: None,
            pool: None,
            parent: None,
        },
    );

    // Seed pools:
    // - pool-client-b: allows only client-b (step 2)
    // - pool-closed: allows client-a, closed until T (step 3)
    // - pool-b: provider-b, allows client-a (step 4)
    // - pool-wip: allows client-a, wip_limit=1 (step 6)
    // - pool-open: allows client-a, wip_limit=4 (step 7)
    for pool in [
        Pool {
            name: "pool-client-b".into(),
            provider: "provider-a".into(),
            account: "acct-b".into(),
            scope: "client-b".into(),
            allowed_scopes: vec!["client-b".into()],
            closed_until: None,
            wip_limit: 2,
            active_wip: 0,
            updated_at: DRILL_NOW.into(),
        },
        Pool {
            name: "pool-closed".into(),
            provider: "provider-a".into(),
            account: "acct-a".into(),
            scope: "client-a".into(),
            allowed_scopes: vec!["client-a".into()],
            closed_until: None,
            wip_limit: 2,
            active_wip: 0,
            updated_at: DRILL_NOW.into(),
        },
        Pool {
            name: "pool-b".into(),
            provider: "provider-b".into(),
            account: "acct-pb".into(),
            scope: "client-a".into(),
            allowed_scopes: vec!["client-a".into()],
            closed_until: None,
            wip_limit: 2,
            active_wip: 0,
            updated_at: DRILL_NOW.into(),
        },
        Pool {
            name: "pool-wip".into(),
            provider: "provider-a".into(),
            account: "acct-wip".into(),
            scope: "client-a".into(),
            allowed_scopes: vec!["client-a".into()],
            closed_until: None,
            wip_limit: 1,
            active_wip: 1,
            updated_at: DRILL_NOW.into(),
        },
        Pool {
            name: "pool-open".into(),
            provider: "provider-a".into(),
            account: "acct-open".into(),
            scope: "client-a".into(),
            allowed_scopes: vec!["client-a".into()],
            closed_until: None,
            wip_limit: 4,
            active_wip: 0,
            updated_at: DRILL_NOW.into(),
        },
    ] {
        upsert_pool(&conn, &pool)?;
    }
    close_pool(&conn, "pool-closed", CLOSED_UNTIL, DRILL_NOW)?;

    // Seed parent leases: worker+a (for step 1) and pm+checkout with origin (for step 7).
    let worker_a_sid = fake.spawn(&[
        "role=worker+a".into(),
        "spawned_by_role=pm+checkout".into(),
        "scope=client-a".into(),
    ])?;
    insert_active_lease(
        &conn,
        &LeaseRow {
            role_key: "worker+a".into(),
            generation: 1,
            state: "active".into(),
            holder_session_id: Some(worker_a_sid.clone()),
            spawned_by_role: "pm+checkout".into(),
            reply_to_role: "pm+checkout".into(),
            scope: "client-a".into(),
        },
    )?;

    let pm_sid = fake.spawn(&[
        "role=pm+checkout".into(),
        "spawned_by_role=operator".into(),
        "scope=client-a".into(),
    ])?;
    insert_active_lease(
        &conn,
        &LeaseRow {
            role_key: "pm+checkout".into(),
            generation: 1,
            state: "active".into(),
            holder_session_id: Some(pm_sid.clone()),
            spawned_by_role: "operator".into(),
            reply_to_role: "operator".into(),
            scope: "client-a".into(),
        },
    )?;
    let parent_origin = Origin {
        who: "owner".into(),
        at: "2026-01-31T11:30:00Z".into(),
        verbatim: "Ship the phase 4 spawn gates offline.".into(),
        source: "order/phase-4".into(),
    };
    conn.execute(
        "INSERT INTO messages (kind, from_role, to_role, reply_to_role, scope, generation, origin, status, payload_path, created_at)
         VALUES ('delegate', 'operator', 'pm+checkout', 'operator', 'client-a', 1, ?1, 'acked', 'origin.md', ?2)",
        params![serde_json::to_string(&parent_origin).expect("origin json"), DRILL_NOW],
    )
    .or_else(|e| fail(ERR, format!("seed parent origin failed: {e}")))?;

    let initial_sessions = fake.list(&[])?.len();
    let mut log = Vec::new();

    // Step 1 (SPN-1): worker+a spawns worker+b -> exit 2, zero spawn calls.
    let s1 = admit_spawn(
        &conn,
        &fake,
        &roster,
        &SpawnRequest {
            role_key: "worker+b".into(),
            re: None,
            reply_to: None,
            caller_session: Some(worker_a_sid),
            scope: Some("client-a".into()),
            pool: Some("pool-open".into()),
            brief_text: "step 1".into(),
            operator_origin: None,
            now_secs,
            briefs_dir: briefs_dir.clone(),
        },
    )?;
    match s1 {
        Err(ref r) if r.requirement == "SPN-1" => {}
        other => return fail(ERR, format!("step 1 expected SPN-1 refusal, got {other:?}")),
    }
    if fake.list(&[])?.len() != initial_sessions {
        return fail(ERR, "step 1 called fake adapter spawn");
    }
    log.push("step 1 OK (SPN-1 exit 2, 0 fake spawns)".into());

    // Step 2 (SPN-2): scope client-a on pool allowing only client-b -> exit 2.
    let s2 = admit_spawn(
        &conn,
        &fake,
        &roster,
        &SpawnRequest {
            role_key: "worker+scope".into(),
            re: None,
            reply_to: None,
            caller_session: None,
            scope: Some("client-a".into()),
            pool: Some("pool-client-b".into()),
            brief_text: "step 2".into(),
            operator_origin: None,
            now_secs,
            briefs_dir: briefs_dir.clone(),
        },
    )?;
    match s2 {
        Err(ref r) if r.requirement == "SPN-2" => {}
        other => return fail(ERR, format!("step 2 expected SPN-2 refusal, got {other:?}")),
    }
    log.push("step 2 OK (SPN-2 exit 2, scope mismatch)".into());

    // Step 3 (SPN-4): pool closed until T -> exit 2 and output contains `closed until <T>`.
    let s3 = admit_spawn(
        &conn,
        &fake,
        &roster,
        &SpawnRequest {
            role_key: "worker+closed".into(),
            re: None,
            reply_to: None,
            caller_session: None,
            scope: Some("client-a".into()),
            pool: Some("pool-closed".into()),
            brief_text: "step 3".into(),
            operator_origin: None,
            now_secs,
            briefs_dir: briefs_dir.clone(),
        },
    )?;
    match s3 {
        Err(ref r)
            if r.requirement == "SPN-4"
                && r.reason.contains(&format!("closed until {CLOSED_UNTIL}")) =>
        {
            log.push(format!("step 3 OK (SPN-4 exit 2, {})", r.format_line()));
        }
        other => {
            return fail(
                ERR,
                format!("step 3 expected SPN-4 closed until {CLOSED_UNTIL}, got {other:?}"),
            );
        }
    }

    // Step 4 (SPN-3): provider-B role spec carrying provider-A option -> exit 2.
    let s4 = admit_spawn(
        &conn,
        &fake,
        &roster,
        &SpawnRequest {
            role_key: "worker-bad-opt+1".into(),
            re: None,
            reply_to: None,
            caller_session: None,
            scope: Some("client-a".into()),
            pool: Some("pool-b".into()),
            brief_text: "step 4".into(),
            operator_origin: None,
            now_secs,
            briefs_dir: briefs_dir.clone(),
        },
    )?;
    match s4 {
        Err(ref r) if r.requirement == "SPN-3" => {}
        other => return fail(ERR, format!("step 4 expected SPN-3 refusal, got {other:?}")),
    }
    log.push("step 4 OK (SPN-3 exit 2, provider option mismatch)".into());

    // Step 5 (SPN-5): unattended role with no permission preset -> exit 2.
    let s5 = admit_spawn(
        &conn,
        &fake,
        &roster,
        &SpawnRequest {
            role_key: "worker-no-preset+1".into(),
            re: None,
            reply_to: None,
            caller_session: None,
            scope: Some("client-a".into()),
            pool: Some("pool-open".into()),
            brief_text: "step 5".into(),
            operator_origin: None,
            now_secs,
            briefs_dir: briefs_dir.clone(),
        },
    )?;
    match s5 {
        Err(ref r) if r.requirement == "SPN-5" => {}
        other => return fail(ERR, format!("step 5 expected SPN-5 refusal, got {other:?}")),
    }
    log.push("step 5 OK (SPN-5 exit 2, missing preset)".into());

    // Step 6 (SPN-6): WIP limit full -> exit 2.
    let s6 = admit_spawn(
        &conn,
        &fake,
        &roster,
        &SpawnRequest {
            role_key: "worker+wip".into(),
            re: None,
            reply_to: None,
            caller_session: None,
            scope: Some("client-a".into()),
            pool: Some("pool-wip".into()),
            brief_text: "step 6".into(),
            operator_origin: None,
            now_secs,
            briefs_dir: briefs_dir.clone(),
        },
    )?;
    match s6 {
        Err(ref r) if r.requirement == "SPN-6" => {}
        other => return fail(ERR, format!("step 6 expected SPN-6 refusal, got {other:?}")),
    }
    if fake.list(&[])?.len() != initial_sessions {
        return fail(ERR, "steps 1..6 must produce zero fake adapter spawns");
    }
    log.push("step 6 OK (SPN-6 exit 2, WIP limit reached)".into());

    // Step 7 (SPN-7): valid spawn of worker+ok -> exit 0, brief has fixed report line + origin,
    // session carries labels role, spawned_by_role, scope.
    let s7 = admit_spawn(
        &conn,
        &fake,
        &roster,
        &SpawnRequest {
            role_key: "worker+ok".into(),
            re: None,
            reply_to: None,
            caller_session: Some(pm_sid),
            scope: Some("client-a".into()),
            pool: Some("pool-open".into()),
            brief_text: "Execute the approved task.".into(),
            operator_origin: None,
            now_secs,
            briefs_dir,
        },
    )?;
    let accepted = match s7 {
        Ok(a) => a,
        Err(r) => {
            return fail(
                ERR,
                format!(
                    "step 7 expected accepted spawn, got refusal: {}",
                    r.format_line()
                ),
            );
        }
    };
    let brief = fs::read_to_string(&accepted.brief_path)
        .or_else(|e| fail(ERR, format!("cannot read step 7 brief: {e}")))?;
    if !brief.contains(FIXED_REPORT_LINE) {
        return fail(ERR, "step 7 brief missing fixed report line");
    }
    if !brief.contains(&parent_origin.verbatim) {
        return fail(ERR, "step 7 brief missing verbatim parent origin");
    }
    let expected_labels = vec![
        "role=worker+ok".to_string(),
        "spawned_by_role=pm+checkout".to_string(),
        "scope=client-a".to_string(),
        "pool=pool-open".to_string(),
        "account=acct-open".to_string(),
    ];
    if accepted.labels != expected_labels
        || fake.list(&expected_labels)? != vec![accepted.session_id.clone()]
    {
        return fail(
            ERR,
            format!("step 7 labels mismatch: {:?}", accepted.labels),
        );
    }
    log.push(format!(
        "step 7 OK (SPN-7 exit 0, labels: {}, {}, {})",
        expected_labels[0], expected_labels[1], expected_labels[2]
    ));
    log.push("drill spawn-gates: PASS".into());
    Ok(log)
}

/// Drill 2 (`plans/phase-4-spawn.md`): `rolekit drill closed-pool`
/// Close the only pool the roster allows while keeping a second disallowed provider open.
/// Spawn must exit 2, print `closed until <T>`, and make zero spawns on the second provider.
pub fn run_drill_closed_pool(home: &Path) -> Res<Vec<String>> {
    ensure_fake_runner_env()?;
    let sandbox = reset_sandbox_dir(home, "drill-closed-pool")?;
    let conn = open_db(&sandbox)?;
    let fake = Fake::persisted(&sandbox)?;
    let briefs_dir = sandbox.join("briefs");
    let now_secs = clock::parse_rfc3339(DRILL_NOW).expect("valid drill clock");

    // Default `worker` role allows only `provider-a`.
    let roster = SpawnRoster::default_roster();

    // Closed roster-allowed pool (provider-a) + open disallowed pool (provider-b).
    upsert_pool(
        &conn,
        &Pool {
            name: "pool-a-only".into(),
            provider: "provider-a".into(),
            account: "acct-a".into(),
            scope: "client-a".into(),
            allowed_scopes: vec!["client-a".into()],
            closed_until: Some(CLOSED_UNTIL.into()),
            wip_limit: 4,
            active_wip: 0,
            updated_at: DRILL_NOW.into(),
        },
    )?;
    upsert_pool(
        &conn,
        &Pool {
            name: "pool-b-disallowed".into(),
            provider: "provider-b".into(),
            account: "acct-b".into(),
            scope: "client-a".into(),
            allowed_scopes: vec!["client-a".into()],
            closed_until: None,
            wip_limit: 4,
            active_wip: 0,
            updated_at: DRILL_NOW.into(),
        },
    )?;

    let res = admit_spawn(
        &conn,
        &fake,
        &roster,
        &SpawnRequest {
            role_key: "worker+blocked".into(),
            re: None,
            reply_to: None,
            caller_session: None,
            scope: Some("client-a".into()),
            pool: None, // automatic selection must NOT jump to disallowed provider-b
            brief_text: "must stay blocked on closed provider-a".into(),
            operator_origin: None,
            now_secs,
            briefs_dir,
        },
    )?;

    let refusal = match res {
        Err(r)
            if r.requirement == "SPN-4"
                && r.reason.contains(&format!("closed until {CLOSED_UNTIL}")) =>
        {
            r
        }
        other => {
            return fail(
                ERR,
                format!("closed-pool expected SPN-4 closed until {CLOSED_UNTIL}, got {other:?}"),
            );
        }
    };
    if !fake.list(&[])?.is_empty() {
        return fail(
            ERR,
            "closed-pool must make zero spawn calls on the disallowed second provider",
        );
    }

    Ok(vec![
        format!(
            "step 1-2 OK (SPN-4 exit 2, {}, 0 fake spawns on provider-b)",
            refusal.format_line()
        ),
        "drill closed-pool: PASS".into(),
    ])
}
