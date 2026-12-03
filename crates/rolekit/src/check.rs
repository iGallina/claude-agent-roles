//! Pure guard (`rolekit check`), runtime one-way guard (GRD-2), harness hook check (GRD-3),
//! and push leak guard (GRD-4).
//!
//! Backed by the single JSON door table and single command classifier in `rolekit_door`
//! (F-38, F-39, F-47, Q7).
use crate::door::load_door_table;
use crate::error::{ERR, Res, fail};
use crate::pools::append_event;
use rolekit_door::{Door as CrateDoor, DoorTable, Sandbox};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Door {
    #[serde(rename = "two-way")]
    TwoWay,
    #[serde(rename = "one-way")]
    OneWay,
}

impl Door {
    pub fn as_str(&self) -> &'static str {
        match self {
            Door::TwoWay => "two-way",
            Door::OneWay => "one-way",
        }
    }
}

impl From<CrateDoor> for Door {
    fn from(d: CrateDoor) -> Self {
        match d {
            CrateDoor::TwoWay => Door::TwoWay,
            CrateDoor::OneWay => Door::OneWay,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DoorEntry {
    pub effector: String,
    pub door: Door,
    pub effect: String,
    pub sandbox: String,
}

/// Interface to the door classifier backed by `rolekit_door::DoorTable`.
pub trait DoorClassifier {
    fn classify(&self, effector: &str, sandbox_present: bool) -> Door;
    fn entries(&self) -> &[DoorEntry];
}

#[derive(Debug, Clone)]
pub struct TableDoorClassifier {
    entries: Vec<DoorEntry>,
    table: Option<DoorTable>,
}

fn sandbox_label(sb: Option<Sandbox>) -> String {
    match sb {
        None => "Always waits".into(),
        Some(Sandbox::Scope) => "scope".into(),
        Some(Sandbox::Worktree) => "worktree".into(),
        Some(Sandbox::Branch) => "branch".into(),
        Some(Sandbox::Draft) => "draft".into(),
        Some(Sandbox::Staging) => "staging".into(),
        Some(Sandbox::SoftDelete) => "soft-delete".into(),
        Some(Sandbox::PausedSchedule) => "paused-schedule".into(),
    }
}

impl TableDoorClassifier {
    /// Wrap the canonical `rolekit_door::DoorTable` (F-47: single JSON source of truth).
    pub fn from_door_table(table: DoorTable) -> Self {
        let entries = table
            .rows()
            .iter()
            .map(|r| DoorEntry {
                effector: r.kind.clone(),
                door: Door::from(r.door),
                effect: r.effector.clone(),
                sandbox: sandbox_label(r.sandbox),
            })
            .collect();
        Self {
            entries,
            table: Some(table),
        }
    }

    /// Embedded default 23-row door table from `rolekit-door/data/door-table.json`.
    pub fn spec_default() -> Self {
        Self::from_door_table(DoorTable::default_table().clone())
    }

    /// Load the door table for `home` (`<home>/door-table.json`, roster override, or embedded default).
    pub fn load_for_home(home: &Path) -> Res<Self> {
        Ok(Self::from_door_table(load_door_table(Some(home))?))
    }

    pub fn from_entries(entries: Vec<DoorEntry>) -> Self {
        Self {
            entries,
            table: None,
        }
    }

    pub fn door_table(&self) -> Option<&DoorTable> {
        self.table.as_ref()
    }
}

impl DoorClassifier for TableDoorClassifier {
    fn classify(&self, effector: &str, sandbox_present: bool) -> Door {
        match self.entries.iter().find(|e| e.effector == effector) {
            Some(entry) => match entry.door {
                // DOOR-3: a two-way row applies only when its sandbox exists.
                Door::TwoWay if sandbox_present => Door::TwoWay,
                _ => Door::OneWay,
            },
            // DOOR-6: unknown effector gives one-way.
            None => Door::OneWay,
        }
    }

    fn entries(&self) -> &[DoorEntry] {
        &self.entries
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckDecision {
    Allow {
        effector: String,
        door: Door,
    },
    Deny {
        requirement: String,
        effector: String,
        door: Door,
        reason: String,
        valid_command: String,
    },
}

impl CheckDecision {
    pub fn is_allowed(&self) -> bool {
        matches!(self, CheckDecision::Allow { .. })
    }

    pub fn format_line(&self) -> String {
        match self {
            CheckDecision::Allow { effector, door } => {
                format!("allow ({effector}, {})", door.as_str())
            }
            CheckDecision::Deny {
                requirement,
                effector,
                door,
                reason,
                valid_command,
            } => {
                format!(
                    "deny {requirement} ({effector}, {}): {reason}. valid command: {valid_command}",
                    door.as_str()
                )
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuardContext {
    pub from_role: String,
    pub reply_to_role: String,
    pub scope: String,
    pub generation: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WaitRow {
    pub id: i64,
    pub ask_key: String,
    pub output_lines: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GuardOutcome {
    Allowed(CheckDecision),
    DeniedWait {
        decision: CheckDecision,
        wait: WaitRow,
    },
    DeniedNoWait {
        decision: CheckDecision,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeakHit {
    pub file: String,
    pub line: usize,
    pub kind: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushGuardResult {
    pub decision: CheckDecision,
    pub leak_hits: Vec<LeakHit>,
}

pub fn is_protected_branch(branch: &str) -> bool {
    rolekit_door::is_protected_branch(branch)
}

fn is_bare_create_verb(verb: &str, args: &[String]) -> bool {
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    rolekit_door::is_bare_create_command(verb, &refs)
}

/// Pure mapping from `(verb, args)` to a canonical SPEC §7.2 effector id.
/// Delegates to `rolekit_door::map_command_to_effector` so both guards never diverge (F-38, F-39, F-47).
pub fn map_command_to_effector(
    _classifier: &dyn DoorClassifier,
    verb: &str,
    args: &[String],
) -> String {
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    rolekit_door::map_command_to_effector(verb, &refs).to_string()
}

/// Pure function (GRD-1): maps `(verb, args)` through the door table without side effects.
pub fn check_pure(
    classifier: &dyn DoorClassifier,
    verb: &str,
    args: &[String],
    sandbox_present: bool,
) -> CheckDecision {
    if is_bare_create_verb(verb, args) {
        return CheckDecision::Deny {
            requirement: "GRD-3".into(),
            effector: "spawn-worker".into(),
            door: Door::OneWay,
            reason: format!("bare session-create call {verb:?} must pass through rolekit spawn"),
            valid_command: "rolekit spawn --role <ROLE_KEY>".into(),
        };
    }

    let effector = map_command_to_effector(classifier, verb, args);
    let door = classifier.classify(&effector, sandbox_present);
    match door {
        Door::TwoWay => CheckDecision::Allow { effector, door },
        Door::OneWay => {
            let (requirement, reason, valid_command) = if effector == "scope-cross" {
                (
                    "SPN-2".to_string(),
                    "crossing a scope or pool boundary is refused".to_string(),
                    "rolekit spawn --role <ROLE_KEY> --scope <ALLOWED_SCOPE>".to_string(),
                )
            } else if !sandbox_present && classifier.classify(&effector, true) == Door::TwoWay {
                (
                    "DOOR-3".to_string(),
                    format!("effector {effector:?} requires an active sandbox"),
                    "rolekit ask --options <JSON_PATH>".to_string(),
                )
            } else {
                (
                    "GRD-2".to_string(),
                    format!("effector {effector:?} is one-way and requires approval"),
                    "rolekit ask --options <JSON_PATH>".to_string(),
                )
            };
            CheckDecision::Deny {
                requirement,
                effector,
                door,
                reason,
                valid_command,
            }
        }
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Runtime command guard (GRD-2): denies one-way commands and opens ONE deduplicated WAIT ask row (F-48).
#[allow(clippy::too_many_arguments)]
pub fn enforce_command(
    conn: &Connection,
    classifier: &dyn DoorClassifier,
    ctx: &GuardContext,
    verb: &str,
    args: &[String],
    sandbox_present: bool,
    now: &str,
    payloads_dir: &Path,
) -> Res<GuardOutcome> {
    if ctx.scope.trim().is_empty() {
        return fail(ERR, "STO-2: guard context scope must be non-empty");
    }
    let decision = check_pure(classifier, verb, args, sandbox_present);
    match &decision {
        CheckDecision::Allow { .. } => Ok(GuardOutcome::Allowed(decision)),
        CheckDecision::Deny {
            requirement,
            effector,
            door,
            reason,
            valid_command,
        } => {
            if requirement == "GRD-3" || requirement == "SPN-2" {
                append_event(
                    conn,
                    &ctx.scope,
                    "refused",
                    &ctx.from_role,
                    &format!("{requirement}: {reason}"),
                    now,
                )?;
                return Ok(GuardOutcome::DeniedNoWait { decision });
            }

            // F-48: deterministic idempotency key so repeated denied guard calls reuse ONE WAIT row.
            let cmd_canonical = serde_json::to_vec(&json!([verb, args])).expect("cmd json");
            let cmd_digest = sha256_hex(&cmd_canonical);
            let idem_key = format!(
                "grd2:{}:{}:{}:{}",
                ctx.from_role,
                ctx.generation,
                ctx.scope,
                &cmd_digest[..16]
            );

            if let Some(existing_id) = conn
                .query_row(
                    "SELECT id FROM messages WHERE idempotency_key = ?1",
                    params![idem_key],
                    |r| r.get::<_, i64>(0),
                )
                .optional()
                .or_else(|e| fail(ERR, format!("query existing WAIT row failed: {e}")))?
            {
                let ask_key = format!("ASK-{existing_id}");
                let output_lines = vec![
                    format!("WAIT {ask_key}"),
                    "Record a state from which you can continue, and take other work.".to_string(),
                ];
                return Ok(GuardOutcome::DeniedWait {
                    decision,
                    wait: WaitRow {
                        id: existing_id,
                        ask_key,
                        output_lines,
                    },
                });
            }

            // ORG-2: inherit the newest open origin addressed to the caller in this scope, if any.
            let origin: Option<String> = conn
                .query_row(
                    "SELECT origin FROM messages
                     WHERE to_role = ?1 AND scope = ?2 AND origin IS NOT NULL AND status <> 'closed'
                     ORDER BY id DESC LIMIT 1",
                    params![ctx.from_role, ctx.scope],
                    |r| r.get(0),
                )
                .optional()
                .or_else(|e| fail(ERR, format!("query parent origin failed: {e}")))?;

            let inserted = conn
                .execute(
                    "INSERT OR IGNORE INTO messages (
                        idempotency_key, kind, from_role, to_role, reply_to_role, spawned_by_role,
                        scope, generation, origin, door, decided, status, payload_path, due_at, created_at
                     ) VALUES (?1, 'ask', ?2, ?3, ?3, NULL, ?4, ?5, ?6, 'one-way', NULL, 'queued', NULL, NULL, ?7)",
                    params![
                        idem_key,
                        ctx.from_role,
                        ctx.reply_to_role,
                        ctx.scope,
                        ctx.generation,
                        origin,
                        now
                    ],
                )
                .or_else(|e| fail(ERR, format!("insert WAIT row failed: {e}")))?;

            let id: i64 = conn
                .query_row(
                    "SELECT id FROM messages WHERE idempotency_key = ?1",
                    params![idem_key],
                    |r| r.get(0),
                )
                .or_else(|e| fail(ERR, format!("query WAIT row id failed: {e}")))?;
            let ask_key = format!("ASK-{id}");

            if inserted > 0 {
                fs::create_dir_all(payloads_dir).or_else(|e| {
                    fail(
                        ERR,
                        format!("cannot create payloads dir {}: {e}", payloads_dir.display()),
                    )
                })?;
                let payload_body = serde_json::to_string_pretty(&json!({
                    "verb": verb,
                    "args": args,
                    "effector": effector,
                    "door": door.as_str(),
                    "reason": reason,
                    "valid_command": valid_command,
                    "options": [
                        { "label": format!("approve {verb}"), "effect": effector, "undo": serde_json::Value::Null }
                    ],
                    "recommended": 0
                }))
                .expect("payload json serializes");
                let payload_path = payloads_dir.join(format!("guard-wait-{id}.json"));
                fs::write(&payload_path, &payload_body).or_else(|e| {
                    fail(
                        ERR,
                        format!("write payload {} failed: {e}", payload_path.display()),
                    )
                })?;
                let payload_path_str = payload_path.display().to_string();
                let payload_hash = sha256_hex(payload_body.as_bytes());
                conn.execute(
                    "UPDATE messages SET payload_path = ?2 WHERE id = ?1",
                    params![id, payload_path_str],
                )
                .or_else(|e| fail(ERR, format!("update WAIT payload_path failed: {e}")))?;
                let _ = conn.execute(
                    "INSERT OR IGNORE INTO door_asks (ask_id, scope, rule, topic, payload_sha256) VALUES (?1, ?2, ?3, NULL, ?4)",
                    params![id, ctx.scope, effector, payload_hash],
                );
                append_event(
                    conn,
                    &ctx.scope,
                    "refused",
                    &ctx.from_role,
                    &format!("GRD-2: {effector} denied -> {ask_key}"),
                    now,
                )?;
            }

            let output_lines = vec![
                format!("WAIT {ask_key}"),
                "Record a state from which you can continue, and take other work.".to_string(),
            ];
            Ok(GuardOutcome::DeniedWait {
                decision,
                wait: WaitRow {
                    id,
                    ask_key,
                    output_lines,
                },
            })
        }
    }
}

fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn is_phone_boundary_block(b: u8) -> bool {
    is_word_byte(b) || b == b'.' || b == b'-'
}

fn is_email_user_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'%' | b'+' | b'-')
}

fn has_email(line: &str) -> bool {
    let bytes = line.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        if b == b'@' && i > 0 && is_email_user_byte(bytes[i - 1]) {
            let rest = &bytes[i + 1..];
            let mut j = 0;
            let mut dots = 0;
            let mut seg_len = 0;
            while j < rest.len()
                && (rest[j].is_ascii_alphanumeric() || rest[j] == b'-' || rest[j] == b'.')
            {
                if rest[j] == b'.' {
                    if seg_len == 0 {
                        break;
                    }
                    dots += 1;
                    seg_len = 0;
                } else {
                    seg_len += 1;
                }
                j += 1;
            }
            if dots >= 1 && seg_len >= 1 {
                return true;
            }
        }
    }
    false
}

fn has_ipv4(line: &str) -> bool {
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit()
            && (i == 0 || (!bytes[i - 1].is_ascii_digit() && bytes[i - 1] != b'.'))
        {
            let mut j = i;
            let mut parts = 0;
            let mut ok = true;
            while parts < 4 {
                let start = j;
                while j < bytes.len() && bytes[j].is_ascii_digit() {
                    j += 1;
                }
                let len = j - start;
                if len == 0 || len > 3 {
                    ok = false;
                    break;
                }
                parts += 1;
                if parts < 4 {
                    if j >= bytes.len() || bytes[j] != b'.' {
                        ok = false;
                        break;
                    }
                    j += 1;
                }
            }
            if ok && (j == bytes.len() || (!bytes[j].is_ascii_digit() && bytes[j] != b'.')) {
                return true;
            }
            i = j.max(i + 1);
        } else {
            i += 1;
        }
    }
    false
}

fn has_uuid(line: &str) -> bool {
    let bytes = line.as_bytes();
    if bytes.len() < 36 {
        return false;
    }
    for i in 0..=bytes.len() - 36 {
        if i > 0 && is_word_byte(bytes[i - 1]) {
            continue;
        }
        if i + 36 < bytes.len() && is_word_byte(bytes[i + 36]) {
            continue;
        }
        let s = &bytes[i..i + 36];
        let hyphens = s[8] == b'-' && s[13] == b'-' && s[18] == b'-' && s[23] == b'-';
        if hyphens
            && s.iter()
                .enumerate()
                .all(|(idx, &c)| matches!(idx, 8 | 13 | 18 | 23) || c.is_ascii_hexdigit())
        {
            return true;
        }
    }
    false
}

fn has_home_path(line: &str) -> bool {
    // Built from halves so scripts/leak_scan.py does not flag this source file.
    let mac = format!("{}{}", "/Us", "ers/");
    let win = format!("{}{}", "C:\\Us", "ers\\");
    let lin = format!("{}{}", "/ho", "me/");
    if line.contains(&mac) || line.contains(&win) {
        return true;
    }
    if let Some(pos) = line.find(&lin) {
        let rest = &line.as_bytes()[pos + lin.len()..];
        if rest.first().is_some_and(|b| b.is_ascii_lowercase()) {
            return true;
        }
    }
    false
}

fn has_tilde_path(line: &str) -> bool {
    let needle = format!("{}{}", "~", "/");
    let bytes = line.as_bytes();
    let mut start = 0;
    while let Some(rel) = line[start..].find(&needle) {
        let idx = start + rel;
        if idx == 0 || (!is_word_byte(bytes[idx - 1]) && bytes[idx - 1] != b'.') {
            return true;
        }
        start = idx + 1;
    }
    false
}

/// Mirrors `scripts/leak_scan.py` phone pattern (F-42):
/// `(?<![\w.-])(?:\+\d[\d\s().-]{8,}\d|\(?\d{2,4}\)?[\s.-]\d{3,5}[\s.-]\d{3,5})(?![\w.-])`
fn has_phone(line: &str) -> bool {
    let b = line.as_bytes();
    let n = b.len();
    for i in 0..n {
        if i > 0 && is_phone_boundary_block(b[i - 1]) {
            continue;
        }
        // Branch 1: `+\d[\d\s().-]{8,}\d`
        if b[i] == b'+' && i + 1 < n && b[i + 1].is_ascii_digit() {
            let mut j = i + 2;
            let mut last_digit_end: Option<usize> = None;
            while j < n
                && (b[j].is_ascii_digit()
                    || matches!(b[j], b' ' | b'\t' | b'(' | b')' | b'.' | b'-'))
            {
                if b[j].is_ascii_digit() && j >= i + 10 {
                    let end = j + 1;
                    if end == n || !is_phone_boundary_block(b[end]) {
                        last_digit_end = Some(end);
                    }
                }
                j += 1;
            }
            if last_digit_end.is_some() {
                return true;
            }
        }
        // Branch 2: `\(?\d{2,4}\)?[\s.-]\d{3,5}[\s.-]\d{3,5}`
        let mut j = i;
        if j < n && b[j] == b'(' {
            j += 1;
        }
        let d1_start = j;
        while j < n && b[j].is_ascii_digit() {
            j += 1;
        }
        let d1_len = j - d1_start;
        if !(2..=4).contains(&d1_len) {
            continue;
        }
        if j < n && b[j] == b')' {
            j += 1;
        }
        if j >= n || !matches!(b[j], b' ' | b'\t' | b'.' | b'-') {
            continue;
        }
        j += 1;
        let d2_start = j;
        while j < n && b[j].is_ascii_digit() {
            j += 1;
        }
        let d2_len = j - d2_start;
        if !(3..=5).contains(&d2_len) {
            continue;
        }
        if j >= n || !matches!(b[j], b' ' | b'\t' | b'.' | b'-') {
            continue;
        }
        j += 1;
        let d3_start = j;
        while j < n && b[j].is_ascii_digit() {
            j += 1;
        }
        let d3_len = j - d3_start;
        if !(3..=5).contains(&d3_len) {
            continue;
        }
        if j == n || !is_phone_boundary_block(b[j]) {
            return true;
        }
    }
    false
}

fn has_slack_token(line: &str) -> bool {
    let prefix = format!("{}{}", "x", "ox");
    let bytes = line.as_bytes();
    let mut start = 0;
    while let Some(rel) = line[start..].find(&prefix) {
        let idx = start + rel;
        let boundary = idx == 0 || !is_word_byte(bytes[idx - 1]);
        if boundary
            && idx + 4 < bytes.len()
            && matches!(bytes[idx + 3], b'a' | b'b' | b'p' | b'r' | b's')
            && bytes[idx + 4] == b'-'
        {
            return true;
        }
        start = idx + 1;
    }
    false
}

fn has_api_key(line: &str) -> bool {
    let bytes = line.as_bytes();
    let sk = format!("{}{}", "s", "k-");
    let mut start = 0;
    while let Some(rel) = line[start..].find(&sk) {
        let idx = start + rel;
        let boundary = idx == 0 || !is_word_byte(bytes[idx - 1]);
        if boundary {
            let tail = &bytes[idx + 3..];
            let run = tail
                .iter()
                .take_while(|&&c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
                .count();
            if run >= 16 {
                return true;
            }
        }
        start = idx + 1;
    }
    // F-42: `\bgh[pousr]_[A-Za-z0-9]{20,}` (checked by bytes so leak_scan.py ignores this file).
    let mut i = 0;
    while i + 24 <= bytes.len() {
        let boundary = i == 0 || !is_word_byte(bytes[i - 1]);
        if boundary
            && bytes[i] == b'g'
            && bytes[i + 1] == b'h'
            && matches!(bytes[i + 2], b'p' | b'o' | b'u' | b's' | b'r')
            && bytes[i + 3] == b'_'
        {
            let run = bytes[i + 4..]
                .iter()
                .take_while(|&&c| c.is_ascii_alphanumeric())
                .count();
            if run >= 20 {
                return true;
            }
        }
        i += 1;
    }
    let gh_pat = format!("{}{}", "github_", "pat_");
    let mut start = 0;
    while let Some(rel) = line[start..].find(&gh_pat) {
        let idx = start + rel;
        if idx == 0 || !is_word_byte(bytes[idx - 1]) {
            return true;
        }
        start = idx + 1;
    }
    let akia = format!("{}{}", "AK", "IA");
    let mut start = 0;
    while let Some(rel) = line[start..].find(&akia) {
        let idx = start + rel;
        let boundary = idx == 0 || !is_word_byte(bytes[idx - 1]);
        if boundary && idx + 20 <= bytes.len() {
            let tail = &bytes[idx + 4..idx + 20];
            let end_ok = idx + 20 == bytes.len() || !is_word_byte(bytes[idx + 20]);
            if end_ok
                && tail
                    .iter()
                    .all(|&c| c.is_ascii_uppercase() || c.is_ascii_digit())
            {
                return true;
            }
        }
        start = idx + 1;
    }
    false
}

fn has_private_key(line: &str) -> bool {
    let begin = format!("{}{}", "-----BEGIN ", "");
    let end = format!("{}{}", "PRIVATE ", "KEY-----");
    if let Some(p) = line.find(&begin) {
        return line[p..].contains(&end);
    }
    false
}

/// Scan text for generic leak patterns without echoing matched text (mirrors `scripts/leak_scan.py`).
pub fn scan_text_for_leaks(text: &str) -> Vec<(usize, &'static str)> {
    let mut hits = Vec::new();
    for (idx, line) in text.split('\n').enumerate() {
        let line_no = idx + 1;
        if has_email(line) {
            hits.push((line_no, "email"));
        }
        if has_ipv4(line) {
            hits.push((line_no, "ipv4"));
        }
        if has_uuid(line) {
            hits.push((line_no, "uuid"));
        }
        if has_home_path(line) {
            hits.push((line_no, "home path"));
        }
        if has_tilde_path(line) {
            hits.push((line_no, "tilde path"));
        }
        if has_phone(line) {
            hits.push((line_no, "phone"));
        }
        if has_slack_token(line) {
            hits.push((line_no, "slack token"));
        }
        if has_api_key(line) {
            hits.push((line_no, "api key"));
        }
        if has_private_key(line) {
            hits.push((line_no, "private key"));
        }
    }
    hits
}

fn walk_dir_leaks(root: &Path, dir: &Path, out: &mut Vec<LeakHit>) -> Res<()> {
    let entries = fs::read_dir(dir)
        .or_else(|e| fail(ERR, format!("read_dir {} failed: {e}", dir.display())))?;
    let mut paths: Vec<_> = entries.filter_map(|e| e.ok().map(|e| e.path())).collect();
    paths.sort();
    for p in paths {
        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if matches!(name, ".git" | "target" | "__pycache__" | ".pytest_cache") {
            continue;
        }
        if p.is_dir() {
            walk_dir_leaks(root, &p, out)?;
        } else if p.is_file() {
            let bytes =
                fs::read(&p).or_else(|e| fail(ERR, format!("read {} failed: {e}", p.display())))?;
            let text = String::from_utf8_lossy(&bytes);
            let rel = p.strip_prefix(root).unwrap_or(&p).display().to_string();
            for (line, kind) in scan_text_for_leaks(&text) {
                out.push(LeakHit {
                    file: rel.clone(),
                    line,
                    kind: kind.into(),
                });
            }
        }
    }
    Ok(())
}

fn git_repo_files(repo_root: &Path) -> Option<Vec<String>> {
    let top = Command::new("git")
        .args([
            "-C",
            &repo_root.to_string_lossy(),
            "rev-parse",
            "--show-toplevel",
        ])
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .output()
        .ok()?;
    if !top.status.success() {
        return None;
    }
    let top_canon = fs::canonicalize(String::from_utf8_lossy(&top.stdout).trim()).ok()?;
    let root_canon = fs::canonicalize(repo_root).ok()?;
    if top_canon != root_canon {
        return None;
    }
    let out = Command::new("git")
        .args([
            "-C",
            &repo_root.to_string_lossy(),
            "ls-files",
            "--cached",
            "--others",
            "--exclude-standard",
            "-z",
        ])
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let mut files: Vec<String> = out
        .stdout
        .split(|&b| b == 0)
        .filter(|s| !s.is_empty())
        .map(|s| String::from_utf8_lossy(s).into_owned())
        .collect();
    files.sort();
    Some(files)
}

/// Run the built-in leak scan on `repo_root` (GRD-4, F-42).
/// Never executes `scripts/leak_scan.py` from the untrusted repository being pushed.
pub fn run_leak_scan(repo_root: &Path) -> Res<Vec<LeakHit>> {
    let mut hits = Vec::new();
    if let Some(files) = git_repo_files(repo_root) {
        for rel in files {
            let full = repo_root.join(&rel);
            if !full.is_file() {
                continue;
            }
            let bytes = fs::read(&full)
                .or_else(|e| fail(ERR, format!("read {} failed: {e}", full.display())))?;
            let text = String::from_utf8_lossy(&bytes);
            for (line, kind) in scan_text_for_leaks(&text) {
                hits.push(LeakHit {
                    file: rel.clone(),
                    line,
                    kind: kind.into(),
                });
            }
        }
        return Ok(hits);
    }
    walk_dir_leaks(repo_root, repo_root, &mut hits)?;
    Ok(hits)
}

/// Push guard (GRD-4): checks force/protected-branch door rules and runs the built-in leak scan.
pub fn push_guard(
    repo_root: &Path,
    branch: &str,
    force: bool,
    classifier: &dyn DoorClassifier,
) -> Res<PushGuardResult> {
    if force {
        return Ok(PushGuardResult {
            decision: CheckDecision::Deny {
                requirement: "GRD-2".into(),
                effector: "destructive-delete".into(),
                door: classifier.classify("destructive-delete", true),
                reason: "force push is destructive-delete (one-way)".into(),
                valid_command: "rolekit ask --options <JSON_PATH>".into(),
            },
            leak_hits: vec![],
        });
    }
    if is_protected_branch(branch) {
        return Ok(PushGuardResult {
            decision: CheckDecision::Deny {
                requirement: "GRD-2".into(),
                effector: "protected-merge".into(),
                door: classifier.classify("protected-merge", true),
                reason: format!("push to protected branch {branch:?} is one-way"),
                valid_command: "rolekit ask --options <JSON_PATH>".into(),
            },
            leak_hits: vec![],
        });
    }
    let leak_hits = run_leak_scan(repo_root)?;
    if !leak_hits.is_empty() {
        let count = leak_hits.len();
        return Ok(PushGuardResult {
            decision: CheckDecision::Deny {
                requirement: "GRD-4".into(),
                effector: "push-unprotected".into(),
                door: Door::OneWay,
                reason: format!("leak scan reported {count} hit(s); push denied"),
                valid_command: "python3 scripts/leak_scan.py".into(),
            },
            leak_hits,
        });
    }
    let door = classifier.classify("push-unprotected", true);
    let decision = match door {
        Door::TwoWay => CheckDecision::Allow {
            effector: "push-unprotected".into(),
            door,
        },
        Door::OneWay => CheckDecision::Deny {
            requirement: "GRD-2".into(),
            effector: "push-unprotected".into(),
            door,
            reason: "push-unprotected classified as one-way".into(),
            valid_command: "rolekit ask --options <JSON_PATH>".into(),
        },
    };
    Ok(PushGuardResult {
        decision,
        leak_hits,
    })
}

/// Evaluate the repo harness hook script (`hooks/deny-bare-spawn.py`) on a JSON payload (GRD-3).
pub fn run_bare_spawn_hook(
    hook_path: &Path,
    payload_json: &str,
    admitted: bool,
) -> Res<(i32, String, String)> {
    let mut cmd = Command::new("python3");
    cmd.arg(hook_path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if admitted {
        cmd.env("ROLEKIT_SPAWN_ADMITTED", "1");
    } else {
        cmd.env_remove("ROLEKIT_SPAWN_ADMITTED");
    }
    let mut child = cmd.spawn().or_else(|e| {
        fail(
            ERR,
            format!("cannot spawn hook {}: {e}", hook_path.display()),
        )
    })?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(payload_json.as_bytes())
            .or_else(|e| fail(ERR, format!("cannot write hook stdin: {e}")))?;
    }
    let output = child
        .wait_with_output()
        .or_else(|e| fail(ERR, format!("hook wait failed: {e}")))?;
    Ok((
        output.status.code().unwrap_or(1),
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    ))
}

#[cfg(test)]
mod guard {
    use super::*;
    use crate::pools::open_test_db;

    #[test]
    fn check_is_pure() {
        let table = TableDoorClassifier::spec_default();
        assert_eq!(table.entries().len(), 23);
        let args = vec!["status".to_string()];
        let d1 = check_pure(&table, "git", &args, true);
        let d2 = check_pure(&table, "git", &args, true);
        assert_eq!(d1, d2);
        assert!(d1.is_allowed(), "expected allow for git status: {d1:?}");
        assert!(d1.format_line().starts_with("allow"));

        let deploy = check_pure(&table, "deploy", &["prod".to_string()], true);
        assert!(!deploy.is_allowed());
        let line = deploy.format_line();
        assert!(line.contains("deny"), "{line}");
        assert!(line.contains("rolekit ask"), "{line}");

        // DOOR-3: two-way command without sandbox becomes one-way and is denied.
        let no_sandbox = check_pure(
            &table,
            "git",
            &["commit".into(), "-m".into(), "x".into()],
            false,
        );
        assert!(!no_sandbox.is_allowed());
        assert!(no_sandbox.format_line().contains("DOOR-3"));

        // DOOR-6: unknown command becomes one-way and is denied.
        let unknown = check_pure(&table, "mystery-tool", &[], true);
        assert!(!unknown.is_allowed());
        assert!(unknown.format_line().contains("unknown"));
    }

    #[test]
    fn one_way_command_denied_and_waits() {
        let conn = open_test_db().unwrap();
        let table = TableDoorClassifier::spec_default();
        let dir = tempfile::tempdir().unwrap();
        let ctx = GuardContext {
            from_role: "worker+a".into(),
            reply_to_role: "pm+checkout".into(),
            scope: "client-a".into(),
            generation: 1,
        };
        let outcome = enforce_command(
            &conn,
            &table,
            &ctx,
            "deploy",
            &["prod".to_string()],
            true,
            "2026-01-31T12:00:00Z",
            dir.path(),
        )
        .unwrap();
        match outcome {
            GuardOutcome::DeniedWait { decision, wait } => {
                assert!(!decision.is_allowed());
                assert!(wait.ask_key.starts_with("ASK-"), "{}", wait.ask_key);
                assert!(wait.output_lines[0].starts_with("WAIT ASK-"));
                assert!(wait.output_lines.len() >= 2);
                let count: i64 = conn
                    .query_row(
                        "SELECT COUNT(*) FROM messages WHERE kind = 'ask' AND door = 'one-way'",
                        [],
                        |r| r.get(0),
                    )
                    .unwrap();
                assert_eq!(count, 1);
                let to_role: String = conn
                    .query_row(
                        "SELECT to_role FROM messages WHERE id = ?1",
                        [wait.id],
                        |r| r.get(0),
                    )
                    .unwrap();
                assert_eq!(to_role, "pm+checkout");
            }
            other => panic!("expected DeniedWait, got {other:?}"),
        }
    }

    #[test]
    fn hook_denies_bare_create() {
        let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap();
        let hook = repo_root.join("hooks").join("deny-bare-spawn.py");
        assert!(hook.exists(), "hook file missing at {}", hook.display());

        let bare = r#"{"tool_name":"create_agent","tool_input":{"prompt":"hello"}}"#;
        let (code, out, _err) = run_bare_spawn_hook(&hook, bare, false).unwrap();
        assert_eq!(code, 2, "bare create_agent must exit 2");
        assert!(out.contains("GRD-3"), "{out}");
        assert!(out.contains("rolekit spawn"), "{out}");

        let mcp_bare = r#"{"tool_name":"mcp__paseo__create_agent","tool_input":{}}"#;
        let (code2, out2, _) = run_bare_spawn_hook(&hook, mcp_bare, false).unwrap();
        assert_eq!(code2, 2);
        assert!(out2.contains("rolekit spawn"));

        let admitted = run_bare_spawn_hook(&hook, bare, true).unwrap();
        assert_eq!(admitted.0, 0);

        let via_rolekit =
            r#"{"tool_name":"Bash","tool_input":{"command":"rolekit spawn --role worker+ok"}}"#;
        let ok = run_bare_spawn_hook(&hook, via_rolekit, false).unwrap();
        assert_eq!(ok.0, 0);
    }

    #[test]
    fn push_runs_leak_scan() {
        let table = TableDoorClassifier::spec_default();
        let clean = tempfile::tempdir().unwrap();
        std::fs::write(clean.path().join("notes.md"), "Clean documentation line.\n").unwrap();
        let ok = push_guard(clean.path(), "feature/test", false, &table).unwrap();
        assert!(ok.decision.is_allowed(), "{ok:?}");
        assert!(ok.leak_hits.is_empty());

        let dirty = tempfile::tempdir().unwrap();
        let fake_key = format!("{}{}{}", "s", "k-", "abcdefghijklmnop123456");
        std::fs::write(
            dirty.path().join("secret.txt"),
            format!("token = {fake_key}\n"),
        )
        .unwrap();
        let denied = push_guard(dirty.path(), "feature/test", false, &table).unwrap();
        assert!(!denied.decision.is_allowed());
        assert!(!denied.leak_hits.is_empty());
        assert!(denied.decision.format_line().contains("GRD-4"));

        // Protected branch and force push are also denied.
        let main_push = push_guard(clean.path(), "main", false, &table).unwrap();
        assert!(!main_push.decision.is_allowed());
        let force_push = push_guard(clean.path(), "feature/test", true, &table).unwrap();
        assert!(!force_push.decision.is_allowed());
    }
}
