//! SPEC §3 role key validation, Origin, SpawnRoster, ProviderModelMap, and lease/origin DB helpers.
use crate::error::{ERR, Res, fail};
use crate::key::is_agent_id;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

pub const MAX_LABEL_LEN: usize = 32;
pub const MAX_KEY_LEN: usize = 128;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedRoleKey {
    pub raw: String,
    pub role_type: String,
    pub segments: Vec<String>,
}

fn valid_label(label: &str) -> Result<(), String> {
    if label.is_empty() || label.len() > MAX_LABEL_LEN {
        return Err(format!(
            "KEY-1: label {label:?} must be 1..={MAX_LABEL_LEN} bytes"
        ));
    }
    if label.contains("--") {
        return Err(format!("KEY-1: label {label:?} must not contain '--'"));
    }
    let bytes = label.as_bytes();
    let is_alnum = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    if !is_alnum(bytes[0]) || !is_alnum(bytes[bytes.len() - 1]) {
        return Err(format!(
            "KEY-1: label {label:?} must start and end with lowercase a-z or 0-9"
        ));
    }
    if !bytes.iter().all(|&b| is_alnum(b) || b == b'-') {
        return Err(format!(
            "KEY-3: label {label:?} contains forbidden character"
        ));
    }
    Ok(())
}

/// Validates a role key against SPEC §3 (`KEY-1`, `KEY-2`, `KEY-3`).
pub fn validate_role_key(raw: &str) -> Result<ParsedRoleKey, String> {
    if raw.is_empty() || raw.len() > MAX_KEY_LEN {
        return Err(format!("KEY-2: role key must be 1..={MAX_KEY_LEN} bytes"));
    }
    if raw
        .chars()
        .any(|c| c.is_ascii_uppercase() || c.is_whitespace() || matches!(c, ':' | '/' | '_'))
    {
        return Err(format!(
            "KEY-3: role key {raw:?} contains forbidden character"
        ));
    }
    if is_agent_id(raw) {
        return Err(format!(
            "KEY-3: UUID-shaped session id {raw:?} is not a role key"
        ));
    }
    let parts: Vec<&str> = raw.split('+').collect();
    for p in &parts {
        if is_agent_id(p) {
            return Err(format!(
                "KEY-3: UUID-shaped segment {p:?} is not allowed in role key"
            ));
        }
        valid_label(p)?;
    }
    Ok(ParsedRoleKey {
        raw: raw.to_string(),
        role_type: parts[0].to_string(),
        segments: parts[1..].iter().map(|s| (*s).to_string()).collect(),
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Origin {
    pub who: String,
    pub at: String,
    pub verbatim: String,
    pub source: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderSpec {
    #[serde(default)]
    pub models: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    pub allowed_options: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderModelMap {
    #[serde(default)]
    pub providers: BTreeMap<String, ProviderSpec>,
}

impl ProviderModelMap {
    /// SPN-3: checks that `provider`, `model`, and every key in `options` are listed for `provider`.
    pub fn validate_role_options(
        &self,
        provider: &str,
        model: &str,
        options: &BTreeMap<String, serde_json::Value>,
    ) -> Result<(), String> {
        let Some(pspec) = self.providers.get(provider) else {
            return Err(format!(
                "provider {provider:?} is not listed in the provider-model map"
            ));
        };
        let Some(model_opts) = pspec.models.get(model) else {
            return Err(format!(
                "model {model:?} is not listed for provider {provider:?}"
            ));
        };
        for opt_key in options.keys() {
            let allowed = model_opts.iter().any(|k| k == opt_key)
                || pspec.allowed_options.iter().any(|k| k == opt_key);
            if !allowed {
                return Err(format!(
                    "option {opt_key:?} is not listed for provider {provider:?} (model {model:?})"
                ));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoleSpec {
    #[serde(default)]
    pub may_spawn: Vec<String>,
    pub provider: String,
    #[serde(default)]
    pub allowed_providers: Vec<String>,
    pub model: String,
    #[serde(default)]
    pub options: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    pub unattended: bool,
    #[serde(default)]
    pub permission_preset: Option<String>,
    #[serde(default)]
    pub allowed_two_way: Option<Vec<String>>,
    #[serde(default)]
    pub scope: Option<String>,
    #[serde(default)]
    pub max_depth: Option<usize>,
}

impl RoleSpec {
    pub fn effective_allowed_providers(&self) -> Vec<String> {
        if self.allowed_providers.is_empty() {
            vec![self.provider.clone()]
        } else {
            self.allowed_providers.clone()
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpawnRoster {
    pub roles: BTreeMap<String, RoleSpec>,
    #[serde(default)]
    pub provider_models: ProviderModelMap,
}

impl SpawnRoster {
    /// Built-in default roster for standalone CLI usage and drills.
    pub fn default_roster() -> Self {
        let mut providers = BTreeMap::new();
        let mut pa_models = BTreeMap::new();
        pa_models.insert(
            "model-a1".into(),
            vec!["thinking_budget".into(), "max_tokens".into()],
        );
        providers.insert(
            "provider-a".into(),
            ProviderSpec {
                models: pa_models,
                allowed_options: vec!["provider_a_flag".into()],
            },
        );

        let mut pb_models = BTreeMap::new();
        pb_models.insert(
            "model-b1".into(),
            vec!["reasoning_effort".into(), "max_tokens".into()],
        );
        providers.insert(
            "provider-b".into(),
            ProviderSpec {
                models: pb_models,
                allowed_options: vec!["provider_b_flag".into()],
            },
        );

        let mut roles = BTreeMap::new();
        roles.insert(
            "cos".into(),
            RoleSpec {
                may_spawn: vec![
                    "am".into(),
                    "pm".into(),
                    "worker".into(),
                    "researcher".into(),
                ],
                provider: "provider-a".into(),
                allowed_providers: vec!["provider-a".into()],
                model: "model-a1".into(),
                options: BTreeMap::new(),
                unattended: false,
                permission_preset: Some("cos".into()),
                allowed_two_way: None,
                scope: Some("default".into()),
                max_depth: Some(4),
            },
        );
        roles.insert(
            "pm".into(),
            RoleSpec {
                may_spawn: vec!["worker".into(), "researcher".into()],
                provider: "provider-a".into(),
                allowed_providers: vec!["provider-a".into()],
                model: "model-a1".into(),
                options: BTreeMap::new(),
                unattended: true,
                permission_preset: Some("pm".into()),
                allowed_two_way: None,
                scope: Some("default".into()),
                max_depth: Some(4),
            },
        );
        roles.insert(
            "worker".into(),
            RoleSpec {
                may_spawn: vec![],
                provider: "provider-a".into(),
                allowed_providers: vec!["provider-a".into()],
                model: "model-a1".into(),
                options: BTreeMap::new(),
                unattended: true,
                permission_preset: Some("worker".into()),
                allowed_two_way: Some(vec![
                    "read".into(),
                    "worktree-write".into(),
                    "push-unprotected".into(),
                    "draft-pr".into(),
                    "sandbox-test".into(),
                    "internal-choice".into(),
                    "docs-write".into(),
                    "report".into(),
                ]),
                scope: None,
                max_depth: Some(4),
            },
        );
        roles.insert(
            "researcher".into(),
            RoleSpec {
                may_spawn: vec![],
                provider: "provider-a".into(),
                allowed_providers: vec!["provider-a".into()],
                model: "model-a1".into(),
                options: BTreeMap::new(),
                unattended: true,
                permission_preset: Some("researcher".into()),
                allowed_two_way: Some(vec!["read".into(), "sandbox-test".into(), "report".into()]),
                scope: None,
                max_depth: Some(4),
            },
        );

        Self {
            roles,
            provider_models: ProviderModelMap { providers },
        }
    }

    pub fn load(home: &Path, explicit: Option<&Path>) -> Res<Self> {
        let candidate = match explicit {
            Some(p) => p.to_path_buf(),
            None => home.join("spawn-roster.json"),
        };
        match std::fs::read_to_string(&candidate) {
            Ok(text) => serde_json::from_str(&text).or_else(|e| {
                fail(
                    ERR,
                    format!("invalid spawn roster at {}: {e}", candidate.display()),
                )
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && explicit.is_none() => {
                Ok(Self::default_roster())
            }
            Err(e) => fail(
                ERR,
                format!("cannot read spawn roster {}: {e}", candidate.display()),
            ),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeaseRow {
    pub role_key: String,
    pub generation: i64,
    pub state: String,
    pub holder_session_id: Option<String>,
    pub spawned_by_role: String,
    pub reply_to_role: String,
    pub scope: String,
}

pub fn get_active_lease_by_session(conn: &Connection, session_id: &str) -> Res<Option<LeaseRow>> {
    conn.query_row(
        "SELECT role_key, generation, state, holder_session_id, spawned_by_role, reply_to_role, scope
         FROM leases WHERE holder_session_id = ?1 AND state = 'active'",
        params![session_id],
        |r| {
            Ok(LeaseRow {
                role_key: r.get(0)?,
                generation: r.get(1)?,
                state: r.get(2)?,
                holder_session_id: r.get(3)?,
                spawned_by_role: r.get(4)?,
                reply_to_role: r.get(5)?,
                scope: r.get(6)?,
            })
        },
    )
    .optional()
    .or_else(|e| fail(ERR, format!("query active lease by session failed: {e}")))
}

pub fn get_active_lease_by_role(conn: &Connection, role_key: &str) -> Res<Option<LeaseRow>> {
    conn.query_row(
        "SELECT role_key, generation, state, holder_session_id, spawned_by_role, reply_to_role, scope
         FROM leases WHERE role_key = ?1 AND state = 'active'",
        params![role_key],
        |r| {
            Ok(LeaseRow {
                role_key: r.get(0)?,
                generation: r.get(1)?,
                state: r.get(2)?,
                holder_session_id: r.get(3)?,
                spawned_by_role: r.get(4)?,
                reply_to_role: r.get(5)?,
                scope: r.get(6)?,
            })
        },
    )
    .optional()
    .or_else(|e| fail(ERR, format!("query active lease by role failed: {e}")))
}

pub fn next_generation(conn: &Connection, role_key: &str) -> Res<i64> {
    conn.query_row(
        "SELECT COALESCE(MAX(generation), 0) + 1 FROM leases WHERE role_key = ?1",
        params![role_key],
        |r| r.get(0),
    )
    .or_else(|e| fail(ERR, format!("query next generation failed: {e}")))
}

pub fn insert_active_lease(conn: &Connection, lease: &LeaseRow) -> Res<()> {
    conn.execute(
        "INSERT INTO leases (role_key, generation, state, holder_session_id, spawned_by_role, reply_to_role, scope)
         VALUES (?1, ?2, 'active', ?3, ?4, ?5, ?6)",
        params![
            lease.role_key,
            lease.generation,
            lease.holder_session_id,
            lease.spawned_by_role,
            lease.reply_to_role,
            lease.scope,
        ],
    )
    .or_else(|e| fail(ERR, format!("insert active lease failed: {e}")))?;
    Ok(())
}

/// Counts ancestors by following `spawned_by_role` in `leases`, returning `Err` on a cycle.
pub fn spawn_chain_depth(
    conn: &Connection,
    start_role: &str,
    target_role_type: &str,
) -> Res<Result<usize, String>> {
    let mut depth = 0usize;
    let mut cur = start_role.to_string();
    let mut visited = vec![cur.clone()];
    while cur != "operator" {
        if cur.split('+').next() == Some(target_role_type) {
            return Ok(Err(format!(
                "cycle detected: ancestor {cur:?} already has role type {target_role_type:?}"
            )));
        }
        let parent: Option<String> = conn
            .query_row(
                "SELECT spawned_by_role FROM leases WHERE role_key = ?1 ORDER BY generation DESC LIMIT 1",
                params![cur],
                |r| r.get(0),
            )
            .optional()
            .or_else(|e| fail(ERR, format!("query spawn parent failed: {e}")))?;
        let Some(p) = parent else {
            break;
        };
        depth += 1;
        if visited.contains(&p) {
            return Ok(Err(format!("cycle detected in spawn chain at {p:?}")));
        }
        visited.push(p.clone());
        cur = p;
    }
    Ok(Ok(depth))
}

/// Fetches the latest immutable `origin` recorded on a row targeting `role_key` (for `ORG-2`).
pub fn latest_origin_for_role(conn: &Connection, role_key: &str) -> Res<Option<Origin>> {
    let raw: Option<String> = conn
        .query_row(
            "SELECT origin FROM messages WHERE to_role = ?1 AND origin IS NOT NULL ORDER BY id DESC LIMIT 1",
            params![role_key],
            |r| r.get(0),
        )
        .optional()
        .or_else(|e| fail(ERR, format!("query latest origin failed: {e}")))?;
    match raw {
        Some(text) => {
            let orig = serde_json::from_str(&text)
                .or_else(|e| fail(ERR, format!("corrupt origin json in store: {e}")))?;
            Ok(Some(orig))
        }
        None => Ok(None),
    }
}
