//! Permission preset generation from the door table (PRE-1) and prompt timeout reporting (PRE-2).
//!
//! Owner gate: presets are generated as data/files in the sandbox or requested output dir only.
//! Nothing is installed into any host harness directory.
use crate::adapters::Obs;
use crate::check::{Door, DoorClassifier};
use crate::clock;
use crate::error::{ERR, Res, fail};
use crate::pools::append_event;
use crate::runner::{Agent, Runner};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

pub const DEFAULT_PROMPT_TIMEOUT_MINUTES: u64 = 10;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PresetRule {
    pub effector: String,
    pub door: Door,
    pub sandbox: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionPreset {
    pub role: String,
    pub generated_from: String,
    pub allow: Vec<PresetRule>,
    pub require_approval: Vec<PresetRule>,
    pub prompt_timeout_minutes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PresetDecision {
    AllowNoPrompt,
    PromptOrDeny,
}

impl PermissionPreset {
    /// Evaluates whether an effector executes without raising a permission prompt (PRE-1).
    pub fn evaluate(&self, effector: &str, in_sandbox: bool) -> PresetDecision {
        if !in_sandbox {
            return PresetDecision::PromptOrDeny;
        }
        if self
            .allow
            .iter()
            .any(|r| r.effector == effector && r.door == Door::TwoWay)
        {
            PresetDecision::AllowNoPrompt
        } else {
            PresetDecision::PromptOrDeny
        }
    }
}

/// Generate one permission preset for `role` strictly from `door_table` (PRE-1).
/// `allowed_effectors`, when `Some`, restricts the role's `allow` set to that subset of `two-way`
/// rows (any `one-way` effector in `allowed_effectors` is ignored and stays in `require_approval`).
pub fn generate_preset(
    role: &str,
    allowed_effectors: Option<&[String]>,
    door_table: &dyn DoorClassifier,
    prompt_timeout_minutes: u64,
) -> PermissionPreset {
    let mut allow = Vec::new();
    let mut require_approval = Vec::new();
    for entry in door_table.entries() {
        let rule = PresetRule {
            effector: entry.effector.clone(),
            door: entry.door,
            sandbox: entry.sandbox.clone(),
        };
        let role_allows = match allowed_effectors {
            Some(list) => list.iter().any(|e| e == &entry.effector),
            None => true,
        };
        if entry.door == Door::TwoWay && role_allows {
            allow.push(rule);
        } else {
            require_approval.push(rule);
        }
    }
    PermissionPreset {
        role: role.to_string(),
        generated_from: "door-table".to_string(),
        allow,
        require_approval,
        prompt_timeout_minutes,
    }
}

/// Generate one preset per role in `role_effectors`.
pub fn generate_all_presets(
    role_effectors: &BTreeMap<String, Option<Vec<String>>>,
    door_table: &dyn DoorClassifier,
    prompt_timeout_minutes: u64,
) -> BTreeMap<String, PermissionPreset> {
    let mut out = BTreeMap::new();
    for (role, allowed) in role_effectors {
        out.insert(
            role.clone(),
            generate_preset(role, allowed.as_deref(), door_table, prompt_timeout_minutes),
        );
    }
    out
}

/// Write generated presets as JSON files into `out_dir` (generate only; installs nothing).
pub fn write_presets_to_dir(
    presets: &BTreeMap<String, PermissionPreset>,
    out_dir: &Path,
) -> Res<Vec<PathBuf>> {
    fs::create_dir_all(out_dir).or_else(|e| {
        fail(
            ERR,
            format!("cannot create presets dir {}: {e}", out_dir.display()),
        )
    })?;
    let mut written = Vec::new();
    for (role, preset) in presets {
        let path = out_dir.join(format!("{role}.json"));
        let mut body = serde_json::to_string_pretty(preset)
            .or_else(|e| fail(ERR, format!("serialize preset {role:?} failed: {e}")))?;
        body.push('\n');
        fs::write(&path, body)
            .or_else(|e| fail(ERR, format!("write preset {} failed: {e}", path.display())))?;
        written.push(path);
    }
    Ok(written)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenPrompt {
    pub session_id: String,
    pub role_key: String,
    pub reply_to_role: String,
    pub scope: String,
    pub generation: i64,
    pub exact_call: String,
    pub opened_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockedPromptReport {
    pub message_id: i64,
    pub role_key: String,
    pub reply_to_role: String,
    pub payload_path: PathBuf,
    pub exact_call: String,
}

#[allow(clippy::too_many_arguments)]
fn record_blocked_prompt(
    conn: &Connection,
    idem_key: &str,
    role_key: &str,
    reply_to_role: &str,
    scope: &str,
    generation: i64,
    exact_call: &str,
    opened_at: &str,
    now_str: &str,
    timeout_minutes: u64,
    payloads_dir: &Path,
) -> Res<Option<BlockedPromptReport>> {
    let existing: Option<i64> = conn
        .query_row(
            "SELECT id FROM messages WHERE idempotency_key = ?1",
            params![idem_key],
            |r| r.get(0),
        )
        .optional()
        .or_else(|e| fail(ERR, format!("query existing PRE-2 report failed: {e}")))?;
    if existing.is_some() {
        return Ok(None);
    }

    let inserted = conn
        .execute(
            "INSERT OR IGNORE INTO messages (
                idempotency_key, kind, from_role, to_role, reply_to_role, spawned_by_role,
                scope, generation, origin, door, decided, status, payload_path, due_at, created_at, report_state
             ) VALUES (?1, 'report', ?2, ?3, ?3, NULL, ?4, ?5, NULL, NULL, NULL, 'queued', NULL, NULL, ?6, 'BLOCKED')",
            params![idem_key, role_key, reply_to_role, scope, generation, now_str],
        )
        .or_else(|e| fail(ERR, format!("insert PRE-2 blocked report failed: {e}")))?;
    if inserted == 0 {
        return Ok(None);
    }
    let message_id = conn.last_insert_rowid();

    fs::create_dir_all(payloads_dir).or_else(|e| {
        fail(
            ERR,
            format!("cannot create payloads dir {}: {e}", payloads_dir.display()),
        )
    })?;
    let payload_path = payloads_dir.join(format!("blocked-prompt-{message_id}.json"));
    let payload = serde_json::to_string_pretty(&json!({
        "status": "BLOCKED",
        "reason": format!("PRE-2: permission prompt open longer than {timeout_minutes} minutes"),
        "role_key": role_key,
        "opened_at": opened_at,
        "exact_call": exact_call,
    }))
    .expect("blocked payload serializes");
    fs::write(&payload_path, payload).or_else(|e| {
        fail(
            ERR,
            format!(
                "write blocked payload {} failed: {e}",
                payload_path.display()
            ),
        )
    })?;

    let payload_path_str = payload_path.display().to_string();
    conn.execute(
        "UPDATE messages SET payload_path = ?2 WHERE id = ?1",
        params![message_id, payload_path_str],
    )
    .or_else(|e| fail(ERR, format!("update PRE-2 payload_path failed: {e}")))?;

    append_event(
        conn,
        scope,
        "refused",
        role_key,
        &format!("PRE-2: prompt open > {timeout_minutes}m -> BLOCKED report #{message_id}"),
        now_str,
    )?;

    Ok(Some(BlockedPromptReport {
        message_id,
        role_key: role_key.to_string(),
        reply_to_role: reply_to_role.to_string(),
        payload_path,
        exact_call: exact_call.to_string(),
    }))
}

/// PRE-2: a permission prompt open strictly longer than `timeout_minutes` (default 10, i.e. > 600 s)
/// becomes exactly one `report` row with `report_state = 'BLOCKED'` to `reply_to_role`.
pub fn check_open_prompts(
    conn: &Connection,
    prompts: &[OpenPrompt],
    now_secs: i64,
    timeout_minutes: u64,
    payloads_dir: &Path,
) -> Res<Vec<BlockedPromptReport>> {
    let threshold_secs = (timeout_minutes as i64).saturating_mul(60);
    let now_str = clock::rfc3339(now_secs);
    let mut created = Vec::new();

    for p in prompts {
        if p.scope.trim().is_empty() {
            return fail(ERR, "STO-2: prompt scope must be non-empty");
        }
        let Some(opened_secs) = clock::parse_rfc3339(&p.opened_at) else {
            return fail(
                ERR,
                format!("invalid opened_at RFC 3339 timestamp: {:?}", p.opened_at),
            );
        };
        let age_secs = now_secs - opened_secs;
        if age_secs <= threshold_secs {
            continue;
        }
        // Deterministic idempotency key without storing any session id (STO-5).
        let idem_key = format!(
            "pre2:{}:{}:{}:{}",
            p.role_key, p.generation, p.opened_at, p.exact_call
        );
        if let Some(rep) = record_blocked_prompt(
            conn,
            &idem_key,
            &p.role_key,
            &p.reply_to_role,
            &p.scope,
            p.generation,
            &p.exact_call,
            &p.opened_at,
            &now_str,
            timeout_minutes,
            payloads_dir,
        )? {
            created.push(rep);
        }
    }

    Ok(created)
}

/// Optional call description stored on an agent record in `fake-runner.json` (used only for
/// offline/sandbox tests when `inspect_detail` returns `open_prompt_age_secs` without an
/// `Obs::PermissionPrompt` event).
fn fake_prompt_call(home: &Path, session_id: &str) -> Option<String> {
    let text = fs::read_to_string(home.join("fake-runner.json")).ok()?;
    let doc: Value = serde_json::from_str(&text).ok()?;
    doc.get("agents")?
        .get(session_id)?
        .get("open_prompt_call")?
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .map(str::to_string)
}

/// PRE-2 runner producer (F-46): inspects active leases against the runner (`observe` +
/// `inspect_detail`) with NO hand-written `open-prompts.json` file. Role, receiver (`reply_to_role`),
/// generation, and scope come strictly from `leases` in SQLite; threshold is strictly `> N*60` s.
pub fn check_runner_prompts(
    conn: &Connection,
    runner: &dyn Runner,
    home: &Path,
    now_secs: i64,
    timeout_minutes: u64,
    payloads_dir: &Path,
) -> Res<Vec<BlockedPromptReport>> {
    let threshold_secs = timeout_minutes.saturating_mul(60);
    let now_str = clock::rfc3339(now_secs);

    // Collect any explicit PermissionPrompt observations keyed by session id.
    let mut obs_prompts: BTreeMap<String, (u64, String)> = BTreeMap::new();
    if let Ok((events, _)) = runner.observe(0) {
        for ev in events {
            if let Obs::PermissionPrompt {
                session,
                age_secs,
                call,
            } = ev
            {
                obs_prompts
                    .entry(session)
                    .and_modify(|e| {
                        if age_secs > e.0 {
                            *e = (age_secs, call.clone());
                        }
                    })
                    .or_insert((age_secs, call));
            }
        }
    }

    let mut stmt = conn
        .prepare(
            "SELECT role_key, generation, holder_session_id, reply_to_role, spawned_by_role, scope
             FROM leases
             WHERE state = 'active' AND holder_session_id IS NOT NULL
             ORDER BY role_key ASC",
        )
        .or_else(|e| fail(ERR, format!("query active leases for PRE-2 failed: {e}")))?;

    struct ActiveLease {
        role_key: String,
        generation: i64,
        session_id: String,
        reply_to_role: Option<String>,
        spawned_by_role: Option<String>,
        scope: String,
    }

    let leases: Vec<ActiveLease> = stmt
        .query_map([], |r| {
            Ok(ActiveLease {
                role_key: r.get(0)?,
                generation: r.get(1)?,
                session_id: r.get(2)?,
                reply_to_role: r.get(3)?,
                spawned_by_role: r.get(4)?,
                scope: r.get(5)?,
            })
        })
        .or_else(|e| fail(ERR, format!("read active leases for PRE-2 failed: {e}")))?
        .collect::<Result<_, _>>()
        .or_else(|e| fail(ERR, format!("collect active leases for PRE-2 failed: {e}")))?;

    let mut created = Vec::new();
    for lease in leases {
        let Some(parent) = lease
            .reply_to_role
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                lease
                    .spawned_by_role
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
            })
        else {
            continue;
        };

        // F-46: the observed prompt names the call at any age; the detail may age it past the limit.
        let observed = obs_prompts.get(&lease.session_id);
        let mut overdue: Option<(u64, String)> = None;
        if let Some((age, call)) = observed
            && *age > threshold_secs
        {
            overdue = Some((*age, call.clone()));
        }

        if let Ok(detail) = runner.inspect_detail(&lease.session_id)
            && detail.state == Agent::Live
            && let Some(age) = detail.open_prompt_age_secs
            && age > threshold_secs
            && overdue.as_ref().is_none_or(|(a, _)| age > *a)
        {
            // The detail only has a later age; the call the observation named stays the call.
            let call = observed
                .map(|(_, c)| c.clone())
                .filter(|c| !c.trim().is_empty())
                .or_else(|| fake_prompt_call(home, &lease.session_id))
                .unwrap_or_else(|| "permission-prompt".to_string());
            overdue = Some((age, call));
        }

        let Some((age_secs, exact_call)) = overdue else {
            continue;
        };
        let opened_at = clock::rfc3339(now_secs.saturating_sub(age_secs as i64));
        // Deterministic idempotency key per (role, generation, call); never embeds session id (STO-5).
        let idem_key = format!(
            "pre2:{}:{}:{}",
            lease.role_key, lease.generation, exact_call
        );
        if let Some(rep) = record_blocked_prompt(
            conn,
            &idem_key,
            &lease.role_key,
            parent,
            &lease.scope,
            lease.generation,
            &exact_call,
            &opened_at,
            &now_str,
            timeout_minutes,
            payloads_dir,
        )? {
            created.push(rep);
        }
    }

    Ok(created)
}

#[cfg(test)]
mod preset {
    use super::*;
    use crate::check::TableDoorClassifier;
    use crate::clock;
    use crate::pools::open_test_db;

    #[test]
    fn generated_from_door_table() {
        let table = TableDoorClassifier::spec_default();
        let worker_preset = generate_preset("worker", None, &table, DEFAULT_PROMPT_TIMEOUT_MINUTES);
        assert_eq!(worker_preset.role, "worker");
        assert_eq!(worker_preset.generated_from, "door-table");
        assert_eq!(worker_preset.allow.len(), 12);
        assert_eq!(worker_preset.require_approval.len(), 11);
        assert!(worker_preset.allow.iter().all(|r| r.door == Door::TwoWay));
        assert!(
            worker_preset
                .require_approval
                .iter()
                .all(|r| r.door == Door::OneWay)
        );

        // Every two-way command inside sandbox raises no prompt; outside sandbox or one-way prompts.
        assert_eq!(
            worker_preset.evaluate("worktree-write", true),
            PresetDecision::AllowNoPrompt
        );
        assert_eq!(
            worker_preset.evaluate("worktree-write", false),
            PresetDecision::PromptOrDeny
        );
        assert_eq!(
            worker_preset.evaluate("deploy", true),
            PresetDecision::PromptOrDeny
        );
        assert_eq!(
            worker_preset.evaluate("unknown", true),
            PresetDecision::PromptOrDeny
        );

        // Role restriction cannot sneak a one-way effector into allow.
        let restricted = generate_preset(
            "researcher",
            Some(&["read".into(), "report".into(), "deploy".into()]),
            &table,
            DEFAULT_PROMPT_TIMEOUT_MINUTES,
        );
        assert_eq!(restricted.allow.len(), 2);
        assert_eq!(
            restricted.evaluate("read", true),
            PresetDecision::AllowNoPrompt
        );
        assert_eq!(
            restricted.evaluate("deploy", true),
            PresetDecision::PromptOrDeny
        );

        // Writing presets writes only to the requested out_dir.
        let out = tempfile::tempdir().unwrap();
        let mut map = BTreeMap::new();
        map.insert("worker".into(), worker_preset);
        map.insert("researcher".into(), restricted);
        let paths = write_presets_to_dir(&map, out.path()).unwrap();
        assert_eq!(paths.len(), 2);
        assert!(out.path().join("worker.json").exists());
        assert!(out.path().join("researcher.json").exists());
    }

    #[test]
    fn old_prompt_gives_one_blocked_row() {
        let conn = open_test_db().unwrap();
        let payloads = tempfile::tempdir().unwrap();
        let prompt = OpenPrompt {
            session_id: crate::runner::fake_id(1),
            role_key: "worker+fix-race".into(),
            reply_to_role: "pm+checkout".into(),
            scope: "client-a".into(),
            generation: 2,
            exact_call: "git push --force origin feature".into(),
            opened_at: "2026-01-31T12:00:00Z".into(),
        };

        // At exactly 10 minutes (600 s, not > 600): zero rows.
        let t10 = clock::parse_rfc3339("2026-01-31T12:10:00Z").unwrap();
        let r0 = check_open_prompts(
            &conn,
            std::slice::from_ref(&prompt),
            t10,
            DEFAULT_PROMPT_TIMEOUT_MINUTES,
            payloads.path(),
        )
        .unwrap();
        assert!(r0.is_empty());

        // At 11 minutes (> 10): exactly one BLOCKED report row to reply_to_role with exact call.
        let t11 = clock::parse_rfc3339("2026-01-31T12:11:00Z").unwrap();
        let r1 = check_open_prompts(
            &conn,
            std::slice::from_ref(&prompt),
            t11,
            DEFAULT_PROMPT_TIMEOUT_MINUTES,
            payloads.path(),
        )
        .unwrap();
        assert_eq!(r1.len(), 1);
        let body = std::fs::read_to_string(&r1[0].payload_path).unwrap();
        assert!(body.contains("BLOCKED"), "{body}");
        assert!(body.contains(&prompt.exact_call), "{body}");
        // STO-5: session id must NOT appear in payload.
        assert!(!body.contains(&prompt.session_id), "{body}");

        let (kind, to_role, scope, report_state): (String, String, String, Option<String>) = conn
            .query_row(
                "SELECT kind, to_role, scope, report_state FROM messages WHERE id = ?1",
                [r1[0].message_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .unwrap();
        assert_eq!(kind, "report");
        assert_eq!(to_role, "pm+checkout");
        assert_eq!(scope, "client-a");
        assert_eq!(report_state.as_deref(), Some("BLOCKED"));

        // Re-running at 12 minutes must NOT insert a second row.
        let t12 = clock::parse_rfc3339("2026-01-31T12:12:00Z").unwrap();
        let r2 = check_open_prompts(
            &conn,
            &[prompt],
            t12,
            DEFAULT_PROMPT_TIMEOUT_MINUTES,
            payloads.path(),
        )
        .unwrap();
        assert!(r2.is_empty());
        let total: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM messages WHERE kind = 'report'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(total, 1);
    }
}
