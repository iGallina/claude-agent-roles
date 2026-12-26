//! Spawn admission engine (SPN-1..8, ORG-1/2, LSE-1..3, STO-2..4).
use crate::clock;
use crate::error::{ERR, Fail, Res, fail};
use crate::pools::{Pool, append_event, bind_pool, get_pool, list_pools};
use crate::runner::still_live;
use crate::runner::{Runner, SpawnSpec};
use crate::spawn::reserve;
use crate::spawn::spec::{
    LeaseRow, Origin, SpawnRoster, get_active_lease_by_session, get_live_lease_by_role,
    insert_active_lease, latest_origin_for_role, next_generation, spawn_chain_depth,
    validate_role_key,
};
use rusqlite::{Connection, params};
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

pub const FIXED_REPORT_LINE: &str =
    "Report when done: rolekit report --status DONE --payload <PATH>";

#[derive(Debug, Clone)]
pub struct SpawnRequest {
    pub role_key: String,
    pub caller_session: Option<String>,
    pub scope: Option<String>,
    pub pool: Option<String>,
    pub brief_text: String,
    pub operator_origin: Option<Origin>,
    /// `--re <ROW>`: the order this spawn serves; its origin is the one the child carries (ORG-2).
    pub re: Option<i64>,
    /// `--reply-to <ROLE_KEY>`: the live parent an operator spawn reports to (#36).
    pub reply_to: Option<String>,
    pub now_secs: i64,
    pub briefs_dir: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpawnRefusal {
    pub requirement: String,
    pub reason: String,
    pub valid_command: String,
}

impl SpawnRefusal {
    pub fn format_line(&self) -> String {
        format!(
            "refused {}: {}. Valid: {}",
            self.requirement, self.reason, self.valid_command
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpawnAccepted {
    pub role_key: String,
    pub session_id: String,
    pub generation: i64,
    pub spawned_by_role: String,
    pub reply_to_role: String,
    pub scope: String,
    pub pool_name: String,
    pub provider: String,
    pub brief_path: PathBuf,
    pub labels: Vec<String>,
    pub origin: Option<Origin>,
}

fn refuse<T>(
    conn: &Connection,
    scope_for_event: &str,
    actor: &str,
    now_str: &str,
    requirement: &str,
    reason: String,
    valid_command: &str,
) -> Res<Result<T, SpawnRefusal>> {
    let ev_scope = if scope_for_event.trim().is_empty() {
        "default"
    } else {
        scope_for_event.trim()
    };
    append_event(
        conn,
        ev_scope,
        "refused",
        actor,
        &format!("{requirement}: {reason}"),
        now_str,
    )?;
    Ok(Err(SpawnRefusal {
        requirement: requirement.to_string(),
        reason,
        valid_command: valid_command.to_string(),
    }))
}

fn select_pool(
    conn: &Connection,
    allowed_providers: &[String],
    requested_pool: Option<&str>,
    scope: &str,
    now_secs: i64,
) -> Res<Result<Pool, (&'static str, String, &'static str)>> {
    if let Some(pool_name) = requested_pool {
        let Some(pool) = get_pool(conn, pool_name)? else {
            return Ok(Err((
                "SPN-4",
                format!("pool {pool_name:?} does not exist"),
                "rolekit pool list",
            )));
        };
        if !allowed_providers.iter().any(|p| p == &pool.provider) {
            return Ok(Err((
                "SPN-4",
                format!(
                    "pool {:?} uses provider {:?} which the roster does not allow",
                    pool.name, pool.provider
                ),
                "rolekit pool list",
            )));
        }
        if !pool.allows_scope(scope) {
            return Ok(Err((
                "SPN-2",
                format!("pool {:?} does not allow scope {scope:?}", pool.name),
                "rolekit spawn --role <ROLE_KEY> --pool <ALLOWED_POOL>",
            )));
        }
        if let Some(until) = pool.is_closed_at(now_secs)? {
            return Ok(Err((
                "SPN-4",
                format!("pool {:?} is closed until {until}", pool.name),
                "rolekit pool list",
            )));
        }
        if !pool.has_capacity() {
            return Ok(Err((
                "SPN-6",
                format!(
                    "pool {:?} reached work-in-progress limit ({}/{})",
                    pool.name, pool.active_wip, pool.wip_limit
                ),
                "rolekit pool list",
            )));
        }
        return Ok(Ok(pool));
    }

    // Automatic selection: consider ONLY pools whose provider is allowed by the roster (SPN-4).
    let all = list_pools(conn)?;
    let roster_pools: Vec<Pool> = all
        .into_iter()
        .filter(|p| allowed_providers.iter().any(|ap| ap == &p.provider))
        .collect();
    if roster_pools.is_empty() {
        return Ok(Err((
            "SPN-4",
            format!("no pool exists for roster-allowed providers {allowed_providers:?}"),
            "rolekit pool list",
        )));
    }

    let scope_pools: Vec<Pool> = roster_pools
        .into_iter()
        .filter(|p| p.allows_scope(scope))
        .collect();
    if scope_pools.is_empty() {
        return Ok(Err((
            "SPN-2",
            format!("no roster-allowed pool allows scope {scope:?}"),
            "rolekit pool list",
        )));
    }

    let mut open_pools = Vec::new();
    let mut earliest_closed: Option<(i64, String, String)> = None;
    for p in scope_pools {
        if let Some(until) = p.is_closed_at(now_secs)? {
            let until_secs = clock::parse_rfc3339(&until).unwrap_or(i64::MAX);
            if earliest_closed
                .as_ref()
                .is_none_or(|(s, _, _)| until_secs < *s)
            {
                earliest_closed = Some((until_secs, until, p.name.clone()));
            }
        } else {
            open_pools.push(p);
        }
    }

    if open_pools.is_empty() {
        let (_, until, name) = earliest_closed.expect("at least one closed pool");
        return Ok(Err((
            "SPN-4",
            format!("pool {name:?} is closed until {until}"),
            "rolekit pool list",
        )));
    }

    for p in open_pools {
        if p.has_capacity() {
            return Ok(Ok(p));
        }
    }

    Ok(Err((
        "SPN-6",
        "all open roster-allowed pools reached their work-in-progress limit".into(),
        "rolekit pool list",
    )))
}

/// The origin of row `row` when it is addressed to `role_key` in `scope` (`None`: no such row).
fn origin_of_row(
    conn: &Connection,
    row: i64,
    role_key: &str,
    scope: &str,
) -> Res<Option<Option<Origin>>> {
    use rusqlite::OptionalExtension;
    let raw: Option<Option<String>> = conn
        .query_row(
            "SELECT origin FROM messages WHERE id = ?1 AND to_role = ?2 AND scope = ?3",
            params![row, role_key, scope],
            |r| r.get(0),
        )
        .optional()
        .or_else(|e| fail(ERR, format!("query origin of row failed: {e}")))?;
    match raw {
        None => Ok(None),
        Some(None) => Ok(Some(None)),
        Some(Some(text)) => {
            Ok(Some(Some(serde_json::from_str(&text).or_else(|e| {
                fail(ERR, format!("corrupt origin json in store: {e}"))
            })?)))
        }
    }
}

fn render_brief(origin: Option<&Origin>, brief_text: &str) -> String {
    let mut out = String::new();
    if let Some(orig) = origin {
        out.push_str("## Origin (verbatim)\n");
        out.push_str(&format!("who: {}\n", orig.who));
        out.push_str(&format!("at: {}\n", orig.at));
        out.push_str(&format!("source: {}\n", orig.source));
        out.push_str("verbatim:\n");
        out.push_str(&orig.verbatim);
        if !orig.verbatim.ends_with('\n') {
            out.push('\n');
        }
        out.push('\n');
    }
    out.push_str("## Task\n");
    out.push_str(brief_text.trim());
    out.push_str("\n\n## Report\n");
    out.push_str(FIXED_REPORT_LINE);
    out.push_str("\n(Allowed states: DONE, BLOCKED, PARTIAL.)\n");
    out
}

struct ReservedSpawn {
    role_key: String,
    generation: i64,
    caller_role: String,
    reply_to_role: String,
    sender_generation: i64,
    scope: String,
    pool: Pool,
    origin: Option<Origin>,
    now_str: String,
    preset: String,
    model: String,
    options: BTreeMap<String, serde_json::Value>,
    token: String,
}

/// Reserve, run, commit: Phase 1 validates every gate and reserves the role key and pool slot in
/// one short write transaction; Phase 2 writes the brief and runs the runner wrapper with no write
/// transaction held; Phase 3 claims the reservation and commits the lease and brief row (SPN-6,
/// LSE-1). A crash between reserve and commit leaves a reservation that expires.
pub fn admit_spawn(
    conn: &Connection,
    runner: &dyn Runner,
    roster: &SpawnRoster,
    req: &SpawnRequest,
) -> Res<Result<SpawnAccepted, SpawnRefusal>> {
    let manage_tx = conn.is_autocommit();
    // Phase 1: reserve.
    if manage_tx {
        conn.execute_batch("BEGIN IMMEDIATE")
            .or_else(|e| fail(ERR, format!("spawn transaction failed to start: {e}")))?;
    }
    let reserved = reserve_inner(conn, roster, req);
    if manage_tx {
        let end = if reserved.is_ok() {
            "COMMIT"
        } else {
            "ROLLBACK"
        };
        conn.execute_batch(end)
            .or_else(|e| fail(ERR, format!("spawn transaction {end} failed: {e}")))?;
    }
    let reserved = match reserved? {
        Ok(r) => r,
        Err(refusal) => return Ok(Err(refusal)),
    };

    // Phase 2: run outside any store write transaction.
    let (session_id, brief_path, labels) = match run_reserved(&reserved, runner, req) {
        Ok(ran) => ran,
        Err(e) => {
            reserve::release(conn, &reserved.role_key, &reserved.token);
            return Err(e);
        }
    };

    // Phase 3: commit.
    let archive_id = session_id.clone();
    if manage_tx
        && let Err(e) = conn.execute_batch("BEGIN IMMEDIATE").or_else(|e| {
            fail(
                ERR,
                format!("spawn commit transaction failed to start: {e}"),
            )
        })
    {
        reserve::release(conn, &reserved.role_key, &reserved.token);
        return Err(with_cleanup(e, runner, &archive_id));
    }
    let committed = commit_inner(conn, reserved.clone(), session_id, brief_path, labels);
    if manage_tx {
        let end = if committed.is_ok() {
            "COMMIT"
        } else {
            "ROLLBACK"
        };
        if let Err(e) = conn
            .execute_batch(end)
            .or_else(|e| fail(ERR, format!("spawn commit transaction {end} failed: {e}")))
        {
            reserve::release(conn, &reserved.role_key, &reserved.token);
            return Err(with_cleanup(e, runner, &archive_id));
        }
    }
    match committed {
        Ok(acc) => Ok(Ok(acc)),
        Err(e) => {
            reserve::release(conn, &reserved.role_key, &reserved.token);
            Err(with_cleanup(e, runner, &archive_id))
        }
    }
}

impl Clone for ReservedSpawn {
    fn clone(&self) -> Self {
        Self {
            role_key: self.role_key.clone(),
            generation: self.generation,
            caller_role: self.caller_role.clone(),
            reply_to_role: self.reply_to_role.clone(),
            sender_generation: self.sender_generation,
            scope: self.scope.clone(),
            pool: self.pool.clone(),
            origin: self.origin.clone(),
            now_str: self.now_str.clone(),
            preset: self.preset.clone(),
            model: self.model.clone(),
            options: self.options.clone(),
            token: self.token.clone(),
        }
    }
}

fn reserve_inner(
    conn: &Connection,
    roster: &SpawnRoster,
    req: &SpawnRequest,
) -> Res<Result<ReservedSpawn, SpawnRefusal>> {
    reserve::purge_expired(conn, req.now_secs)?;
    let now_str = clock::rfc3339(req.now_secs);
    let fallback_scope = req.scope.as_deref().unwrap_or("default");

    // 1. Validate target role key (KEY-1..3) and presence in roster (KEY-4).
    let parsed_target = match validate_role_key(&req.role_key) {
        Ok(k) => k,
        Err(why) => {
            // F-07: the parser names its own requirement (KEY-1..3); print that one, once.
            let (id, rest) = match why.split_once(": ") {
                Some((id, rest)) if id.starts_with("KEY-") => (id.to_string(), rest.to_string()),
                _ => ("KEY-1".to_string(), why.clone()),
            };
            return refuse(
                conn,
                fallback_scope,
                "operator",
                &now_str,
                &id,
                rest,
                "rolekit spawn --role <ROLE_KEY>",
            );
        }
    };
    let Some(target_spec) = roster.roles.get(&parsed_target.role_type) else {
        return refuse(
            conn,
            fallback_scope,
            "operator",
            &now_str,
            "KEY-4",
            format!(
                "role type {:?} is not declared in the roster",
                parsed_target.role_type
            ),
            "rolekit spawn --role <ROSTER_ROLE_KEY>",
        );
    };

    if let Err((why, valid)) = roster.check_shape(&parsed_target) {
        return refuse(
            conn,
            fallback_scope,
            "operator",
            &now_str,
            "KEY-4",
            why,
            &valid,
        );
    }

    // 2. Resolve caller from ROLEKIT_SESSION (GEN-6), enforce SPN-1 / SPN-8 / ORG-1 / LSE-3.
    let (caller_role, scope, origin, sender_generation) = match &req.caller_session {
        // H-03: a present-but-blank session is never the operator; it has no lease (LSE-3).
        Some(sid) if sid.trim().is_empty() => {
            return refuse(
                conn,
                fallback_scope,
                "session",
                &now_str,
                "LSE-3",
                "caller session is empty".into(),
                "rolekit spawn --role <ROLE_KEY>",
            );
        }
        Some(sid) => {
            if req.operator_origin.is_some() {
                return refuse(
                    conn,
                    fallback_scope,
                    "session",
                    &now_str,
                    "ORG-1",
                    "a session verb must not accept an origin field as an argument".into(),
                    "rolekit spawn --role <ROLE_KEY>",
                );
            }
            let Some(caller_lease) = get_active_lease_by_session(conn, sid)? else {
                return refuse(
                    conn,
                    fallback_scope,
                    "session",
                    &now_str,
                    "LSE-3",
                    "caller session does not hold an active lease".into(),
                    "rolekit spawn --role <ROLE_KEY>",
                );
            };
            let caller_type = caller_lease
                .role_key
                .split('+')
                .next()
                .unwrap_or(&caller_lease.role_key);
            let allowed_children = roster
                .roles
                .get(caller_type)
                .map(|r| r.may_spawn.as_slice())
                .unwrap_or(&[]);
            if !allowed_children
                .iter()
                .any(|c| c == &parsed_target.role_type)
            {
                return refuse(
                    conn,
                    &caller_lease.scope,
                    &caller_lease.role_key,
                    &now_str,
                    "SPN-1",
                    format!(
                        "caller {:?} (type {:?}) has no may_spawn edge to {:?}",
                        caller_lease.role_key, caller_type, parsed_target.role_type
                    ),
                    "rolekit ask --options <JSON_PATH>",
                );
            }
            match spawn_chain_depth(conn, &caller_lease.role_key, &parsed_target.role_type)? {
                Err(cycle_msg) => {
                    return refuse(
                        conn,
                        &caller_lease.scope,
                        &caller_lease.role_key,
                        &now_str,
                        "SPN-1",
                        cycle_msg,
                        "rolekit ask --options <JSON_PATH>",
                    );
                }
                Ok(depth) => {
                    if let Some(max_d) = target_spec.max_depth
                        && depth + 1 > max_d
                    {
                        return refuse(
                            conn,
                            &caller_lease.scope,
                            &caller_lease.role_key,
                            &now_str,
                            "SPN-1",
                            format!("spawn depth {} exceeds limit {max_d}", depth + 1),
                            "rolekit ask --options <JSON_PATH>",
                        );
                    }
                }
            }
            let resolved_scope = match &req.scope {
                Some(s) if !s.trim().is_empty() && s != &caller_lease.scope => {
                    return refuse(
                        conn,
                        &caller_lease.scope,
                        &caller_lease.role_key,
                        &now_str,
                        "SPN-2",
                        format!(
                            "caller in scope {:?} cannot cross into scope {s:?}",
                            caller_lease.scope
                        ),
                        "rolekit spawn --role <ROLE_KEY>",
                    );
                }
                _ => caller_lease.scope.clone(),
            };
            let parent_origin = match req.re {
                Some(row) => {
                    match origin_of_row(conn, row, &caller_lease.role_key, &caller_lease.scope)? {
                        Some(o) => o,
                        None => {
                            return refuse(
                                conn,
                                &caller_lease.scope,
                                &caller_lease.role_key,
                                &now_str,
                                "ORG-2",
                                format!(
                                    "row {row} is not addressed to {:?}, so it cannot be the order of this spawn",
                                    caller_lease.role_key
                                ),
                                "rolekit spawn --role <ROLE_KEY> --re <ROW_ID>",
                            );
                        }
                    }
                }
                None => latest_origin_for_role(conn, &caller_lease.role_key, &caller_lease.scope)?,
            };
            (
                caller_lease.role_key,
                resolved_scope,
                parent_origin,
                caller_lease.generation,
            )
        }
        None => {
            let resolved_scope = req
                .scope
                .clone()
                .filter(|s| !s.trim().is_empty())
                .or_else(|| target_spec.scope.clone().filter(|s| !s.trim().is_empty()))
                .unwrap_or_else(|| "default".into());
            (
                "operator".to_string(),
                resolved_scope,
                req.operator_origin.clone(),
                0,
            )
        }
    };

    if scope.trim().is_empty() {
        return refuse(
            conn,
            "default",
            &caller_role,
            &now_str,
            "STO-2",
            "spawn scope must be non-empty".into(),
            "rolekit spawn --role <ROLE_KEY> --scope <SCOPE>",
        );
    }

    // 3. SPN-3: Validate role spec provider, model, and options against provider-model map.
    if let Err(why) = roster.provider_models.validate_role_options(
        &target_spec.provider,
        &target_spec.model,
        &target_spec.options,
    ) {
        return refuse(
            conn,
            &scope,
            &caller_role,
            &now_str,
            "SPN-3",
            why,
            "rolekit spawn --role <ROLE_KEY>",
        );
    }

    // 4. SPN-5: Unattended role must carry a permission preset that `presets generate` makes:
    //    one for each role type of the roster (PRE-1).
    let preset = target_spec
        .permission_preset
        .as_deref()
        .unwrap_or("")
        .trim()
        .to_string();
    // PRE-1 makes one preset for each role: the preset of a role carries the name of its type.
    if target_spec.unattended && (preset.is_empty() || preset != parsed_target.role_type) {
        return refuse(
            conn,
            &scope,
            &caller_role,
            &now_str,
            "SPN-5",
            if preset.is_empty() {
                format!(
                    "unattended role {:?} has no permission preset",
                    parsed_target.role_type
                )
            } else {
                format!(
                    "unattended role {:?} names permission preset {preset:?}; presets generate makes {:?} for it",
                    parsed_target.role_type, parsed_target.role_type
                )
            },
            "rolekit presets generate",
        );
    }

    // 5. SPN-2 (scope), SPN-4 (closed pool / allowed providers), SPN-6 (WIP limit).
    let allowed_providers = target_spec.effective_allowed_providers();
    let pool = match select_pool(
        conn,
        &allowed_providers,
        req.pool.as_deref().or(target_spec.pool.as_deref()),
        &scope,
        req.now_secs,
    )? {
        Ok(p) => p,
        Err((req_id, why, valid_cmd)) => {
            return refuse(conn, &scope, &caller_role, &now_str, req_id, why, valid_cmd);
        }
    };

    // 6. LSE-1: At most one active lease or in-flight spawn per role key.
    // A key in `rotating` still has a holder: a spawn now would make a second one (F-64).
    if get_live_lease_by_role(conn, &parsed_target.raw)?.is_some() {
        return refuse(
            conn,
            &scope,
            &caller_role,
            &now_str,
            "LSE-1",
            format!(
                "role key {:?} already has an active or rotating lease",
                parsed_target.raw
            ),
            "rolekit list",
        );
    }
    if let Some(until) = reserve::active(conn, &parsed_target.raw, req.now_secs)? {
        return refuse(
            conn,
            &scope,
            &caller_role,
            &now_str,
            "LSE-1",
            format!(
                "role key {:?} already has a spawn in progress (reserved until {until})",
                parsed_target.raw
            ),
            "rolekit list",
        );
    }

    // #36: decide where the reports go before anything is written or started.
    let reply_to_role = match reply_target(conn, roster, req, &caller_role, target_spec, &scope)? {
        Ok(r) => r,
        Err((why, valid)) => {
            return refuse(conn, &scope, &caller_role, &now_str, "SPN-7", why, &valid);
        }
    };

    let generation = next_generation(conn, &parsed_target.raw)?;
    let token = reserve::next_token();
    if !reserve::insert(
        conn,
        &parsed_target.raw,
        Some(&pool.name),
        &scope,
        &token,
        req.now_secs,
        reserve::ttl_secs(),
    )? {
        return refuse(
            conn,
            &scope,
            &caller_role,
            &now_str,
            "LSE-1",
            format!(
                "role key {:?} already has a spawn in progress",
                parsed_target.raw
            ),
            "rolekit list",
        );
    }

    Ok(Ok(ReservedSpawn {
        role_key: parsed_target.raw,
        generation,
        caller_role,
        reply_to_role,
        sender_generation,
        scope,
        pool,
        origin,
        now_str,
        preset,
        model: target_spec.model.clone(),
        options: target_spec.options.clone(),
        token,
    }))
}

/// Phase 2 (SPN-7): writes the child brief and runs the runner outside the store's write lock.
fn run_reserved(
    r: &ReservedSpawn,
    runner: &dyn Runner,
    req: &SpawnRequest,
) -> Res<(String, PathBuf, Vec<String>)> {
    fs::create_dir_all(&req.briefs_dir).or_else(|e| {
        fail(
            ERR,
            format!("cannot create briefs dir {}: {e}", req.briefs_dir.display()),
        )
    })?;
    let safe_name = r.role_key.replace('+', "_");
    let brief_path = req
        .briefs_dir
        .join(format!("{safe_name}-gen{}.md", r.generation));
    let brief_body = render_brief(r.origin.as_ref(), &req.brief_text);
    fs::write(&brief_path, &brief_body).or_else(|e| {
        fail(
            ERR,
            format!("cannot write brief {}: {e}", brief_path.display()),
        )
    })?;

    let mut labels = vec![
        format!("role={}", r.role_key),
        format!("spawned_by_role={}", r.caller_role),
        format!("scope={}", r.scope),
    ];
    labels.extend(r.pool.labels());
    let spec = SpawnSpec {
        role: r.role_key.clone(),
        provider: r.pool.provider.clone(),
        model: r.model.clone(),
        options: r
            .options
            .iter()
            .map(|(k, v)| {
                let text = match v {
                    serde_json::Value::String(t) => t.clone(),
                    other => other.to_string(),
                };
                (k.clone(), text)
            })
            .collect(),
        preset: r.preset.clone(),
        labels: labels.clone(),
        prompt_path: brief_path.display().to_string(),
    };
    let session_id = runner.spawn_spec(&spec)?;
    // MSG-2: a delivery id makes a retry of this brief a no-op.
    let delivery_id = format!("spawn-{}-gen{}", r.role_key, r.generation);
    if let Err(e) = runner.send_with_id(&session_id, &brief_body, &delivery_id) {
        return Err(with_cleanup(e, runner, &session_id));
    }
    Ok((session_id, brief_path, labels))
}

/// Phase 3: claims the reservation and writes the lease, delegate row, delivery record and pool.
fn commit_inner(
    conn: &Connection,
    r: ReservedSpawn,
    session_id: String,
    brief_path: PathBuf,
    labels: Vec<String>,
) -> Res<SpawnAccepted> {
    if !reserve::claim(conn, &r.role_key, &r.token)?
        || get_live_lease_by_role(conn, &r.role_key)?.is_some()
    {
        return fail(
            ERR,
            format!(
                "LSE-1: spawn reservation for {:?} expired or was replaced before commit",
                r.role_key
            ),
        );
    }

    insert_active_lease(
        conn,
        &LeaseRow {
            role_key: r.role_key.clone(),
            generation: r.generation,
            state: "active".into(),
            holder_session_id: Some(session_id.clone()),
            spawned_by_role: r.caller_role.clone(),
            reply_to_role: r.reply_to_role.clone(),
            scope: r.scope.clone(),
        },
    )?;
    // Bound when the spawn began: the child got its brief before this commit, and the digest
    // door tells a new role only of a turn that started after its lease.
    conn.execute(
        "UPDATE leases SET updated_at = ?2 WHERE role_key = ?1 AND state = 'active'",
        rusqlite::params![r.role_key, r.now_str],
    )
    .or_else(|e| fail(ERR, format!("stamp of the lease failed: {e}")))?;

    let origin_json = r
        .origin
        .as_ref()
        .map(serde_json::to_string)
        .transpose()
        .or_else(|e| fail(ERR, format!("serialize origin failed: {e}")))?;
    let brief_path_str = brief_path.display().to_string();
    conn.execute(
        "INSERT INTO messages (
            idempotency_key, kind, from_role, to_role, reply_to_role, spawned_by_role,
            scope, generation, origin, door, decided, status, payload_path, due_at, created_at
         ) VALUES (NULL, 'delegate', ?1, ?2, ?1, ?1, ?3, ?4, ?5, NULL, NULL, 'delivered', ?6, NULL, ?7)",
        params![
            r.caller_role,
            r.role_key,
            r.scope,
            r.sender_generation,
            origin_json,
            brief_path_str,
            r.now_str,
        ],
    )
    .or_else(|e| fail(ERR, format!("insert delegate envelope failed: {e}")))?;
    // MSG-1: the brief reached the child, so the row carries its delivery record.
    conn.execute(
        "INSERT INTO message_records (message_id, record, role_key, generation, scope, at)
         VALUES (?1, 'delivery', ?2, ?3, ?4, ?5)",
        params![
            conn.last_insert_rowid(),
            r.role_key,
            r.generation,
            r.scope,
            r.now_str
        ],
    )
    .or_else(|e| fail(ERR, format!("insert delivery record failed: {e}")))?;

    bind_pool(conn, &r.role_key, &r.pool.name, &r.scope)?;
    append_event(
        conn,
        &r.scope,
        "spawned",
        &r.caller_role,
        &format!(
            "SPN-7: {} on pool {} (gen {})",
            r.role_key, r.pool.name, r.generation
        ),
        &r.now_str,
    )?;

    Ok(SpawnAccepted {
        role_key: r.role_key,
        session_id,
        generation: r.generation,
        spawned_by_role: r.caller_role,
        reply_to_role: r.reply_to_role,
        scope: r.scope,
        pool_name: r.pool.name,
        provider: r.pool.provider,
        brief_path,
        labels,
        origin: r.origin,
    })
}

/// Archives the session of a failed spawn; a refused archive is added to the reason.
fn with_cleanup(mut e: Fail, runner: &dyn Runner, session: &str) -> Fail {
    if let Some(left) = still_live(session, runner.discard(session)) {
        e.msg = format!("{}; {left}", e.msg);
    }
    e
}

/// #36: where the reports of a new session go. A session caller is the parent. An operator spawn
/// follows the roster `parent`: the one live key of that role type in `scope`, or the key that
/// `--reply-to` names. With no live holder, the type name is the key only when the parent takes a
/// bare key: its reports wait until a holder exists. No roster parent keeps the operator.
/// `Err` is the reason and the valid command.
fn reply_target(
    conn: &Connection,
    roster: &SpawnRoster,
    req: &SpawnRequest,
    caller_role: &str,
    target_spec: &crate::spawn::spec::RoleSpec,
    scope: &str,
) -> Res<Result<String, (String, String)>> {
    let child = &req.role_key;
    if caller_role != "operator" {
        return Ok(match req.reply_to {
            None => Ok(caller_role.to_string()),
            Some(_) => Err((
                "--reply-to is an operator flag; a session is the parent of its children".into(),
                format!("rolekit spawn --role {child}"),
            )),
        });
    }
    let Some(parent) = target_spec
        .parent
        .as_deref()
        .filter(|p| !p.trim().is_empty())
    else {
        return Ok(match req.reply_to {
            None => Ok(caller_role.to_string()),
            Some(_) => Err((
                format!("the role of {child:?} has no roster parent, so --reply-to has no use"),
                format!("rolekit spawn --role {child} --scope {scope}"),
            )),
        });
    };
    let mut stmt = conn
        .prepare(
            "SELECT DISTINCT role_key FROM leases
             WHERE scope = ?1 AND state IN ('active','rotating') ORDER BY role_key",
        )
        .or_else(|e| fail(ERR, format!("query parent lease failed: {e}")))?;
    let live = stmt
        .query_map(params![scope], |r| r.get::<_, String>(0))
        .or_else(|e| fail(ERR, format!("query parent lease failed: {e}")))?
        .collect::<Result<Vec<String>, _>>()
        .or_else(|e| fail(ERR, format!("read parent lease failed: {e}")))?
        .into_iter()
        .filter(|k| k.split('+').next() == Some(parent))
        .collect::<Vec<_>>();
    let choose = format!("rolekit spawn --role {child} --scope {scope} --reply-to <ROLE_KEY>");
    if let Some(named) = &req.reply_to {
        return Ok(if live.contains(named) {
            Ok(named.clone())
        } else {
            Err((
                format!(
                    "{named:?} is not a live {parent} in scope {scope:?} (live: {})",
                    if live.is_empty() {
                        "none".to_string()
                    } else {
                        live.join(", ")
                    }
                ),
                choose,
            ))
        });
    }
    Ok(match live.as_slice() {
        [one] => Ok(one.clone()),
        [] => {
            let bare_fits = validate_role_key(parent).is_ok_and(|k| roster.check_shape(&k).is_ok());
            if bare_fits {
                Ok(parent.to_string())
            } else {
                Err((
                    format!(
                        "no live {parent} in scope {scope:?} to take the reports; spawn the parent first"
                    ),
                    format!("rolekit spawn --role {parent}+<area> --scope {scope}"),
                ))
            }
        }
        many => Err((
            format!(
                "several live {parent} in scope {scope:?}: {}",
                many.join(", ")
            ),
            choose,
        )),
    })
}
