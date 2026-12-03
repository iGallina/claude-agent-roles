//! Permission preset generation from the door table (PRE-1) and prompt timeout reporting (PRE-2).
//!
//! Owner gate: presets are generated as data/files in the sandbox or requested output dir only.
//! Nothing is installed into any host harness directory.
use crate::check::{Door, DoorClassifier};
use crate::clock;
use crate::error::{ERR, Res, fail};
use crate::pools::append_event;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::json;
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

/// PRE-2: a permission prompt open longer than `timeout_minutes` (default 10) becomes exactly one
/// `report` row with state `BLOCKED` to `reply_to_role`, containing the exact call in `payload_path`.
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
        let existing: Option<i64> = conn
            .query_row(
                "SELECT id FROM messages WHERE idempotency_key = ?1",
                params![idem_key],
                |r| r.get(0),
            )
            .optional()
            .or_else(|e| fail(ERR, format!("query existing PRE-2 report failed: {e}")))?;
        if existing.is_some() {
            continue;
        }

        fs::create_dir_all(payloads_dir).or_else(|e| {
            fail(
                ERR,
                format!("cannot create payloads dir {}: {e}", payloads_dir.display()),
            )
        })?;
        let next_seq: i64 = conn
            .query_row("SELECT COALESCE(MAX(id), 0) + 1 FROM messages", [], |r| {
                r.get(0)
            })
            .or_else(|e| fail(ERR, format!("query next message id failed: {e}")))?;
        let payload_path = payloads_dir.join(format!("blocked-prompt-{next_seq}.json"));
        let payload = serde_json::to_string_pretty(&json!({
            "status": "BLOCKED",
            "reason": format!("PRE-2: permission prompt open longer than {timeout_minutes} minutes"),
            "role_key": p.role_key,
            "opened_at": p.opened_at,
            "exact_call": p.exact_call,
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
            "INSERT INTO messages (
                idempotency_key, kind, from_role, to_role, reply_to_role, spawned_by_role,
                scope, generation, origin, door, decided, status, payload_path, due_at, created_at
             ) VALUES (?1, 'report', ?2, ?3, ?3, NULL, ?4, ?5, NULL, NULL, NULL, 'queued', ?6, NULL, ?7)",
            params![idem_key, p.role_key, p.reply_to_role, p.scope, p.generation, payload_path_str, now_str],
        )
        .or_else(|e| fail(ERR, format!("insert PRE-2 blocked report failed: {e}")))?;
        let message_id = conn.last_insert_rowid();

        append_event(
            conn,
            &p.scope,
            "refused",
            &p.role_key,
            &format!("PRE-2: prompt open > {timeout_minutes}m -> BLOCKED report #{message_id}"),
            &now_str,
        )?;

        created.push(BlockedPromptReport {
            message_id,
            role_key: p.role_key.clone(),
            reply_to_role: p.reply_to_role.clone(),
            payload_path,
            exact_call: p.exact_call.clone(),
        });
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

        // At 9 minutes (not > 10): zero rows.
        let t9 = clock::parse_rfc3339("2026-01-31T12:09:00Z").unwrap();
        let r0 = check_open_prompts(
            &conn,
            std::slice::from_ref(&prompt),
            t9,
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

        let (kind, to_role, scope): (String, String, String) = conn
            .query_row(
                "SELECT kind, to_role, scope FROM messages WHERE id = ?1",
                [r1[0].message_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(kind, "report");
        assert_eq!(to_role, "pm+checkout");
        assert_eq!(scope, "client-a");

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
