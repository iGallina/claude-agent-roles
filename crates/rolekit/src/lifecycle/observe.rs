//! Observations and inputs that `tick` reads: turn health, notes, role state files, `done_when`.
//! Each is a trait with an in-memory fake; the adapter and ledger lanes supply the real ones.
use crate::error::{ERR, Res, fail};
use std::collections::HashMap;
use std::sync::Mutex;

/// What adapter `inspect` says about a live session (SPEC Section 13, call 4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Obs {
    pub context_used: u64,
    pub can_take_turn: bool,
}

/// Why a live holder cannot take a turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    /// A usage limit: a new session would hit it too.
    Limit,
    /// The adapter cannot say: never guess, hold the role.
    Unknown,
    /// Any other failed turn.
    Other,
}

pub trait Observer {
    fn observe(&self, session: &str) -> Res<Obs>;
    /// The cause, asked only of a holder that cannot take a turn.
    fn failure(&self, _session: &str) -> Failure {
        Failure::Other
    }
}

/// Roster thresholds. Data, not code: one context budget for each role type, with a default.
#[derive(Debug, Clone)]
pub struct Policy {
    pub default_context_budget: u64,
    pub per_role_type: HashMap<String, u64>,
}

impl Policy {
    pub fn new(default_context_budget: u64) -> Policy {
        Policy {
            default_context_budget,
            per_role_type: HashMap::new(),
        }
    }

    pub fn budget_for(&self, role_key: &str) -> u64 {
        let role_type = role_key.split('+').next().unwrap_or(role_key);
        self.per_role_type
            .get(role_type)
            .copied()
            .unwrap_or(self.default_context_budget)
    }
}

/// The one optional note a healthy old holder may leave (`LIF-3`). A read, never a wait.
pub trait NoteSource {
    fn note(&self, role_key: &str, generation: u64) -> Option<String>;
}

/// The role state file (`LIF-2`).
pub trait RoleState {
    fn read(&self, role_key: &str) -> Option<String>;
    /// The spawn fields of the role type in the roster: provider, model, options, permission
    /// preset (PRE-1, F-63a). Labels and prompt path are the caller's. Empty when none is known.
    fn spawn_spec(&self, _role_key: &str) -> crate::adapters::SpawnSpec {
        crate::adapters::SpawnSpec::default()
    }
    /// The `pool` and `account` labels of the pool slot that `role_key` holds. Empty: no slot.
    fn pool_labels(&self, _role_key: &str) -> Vec<String> {
        Vec::new()
    }
    /// Set the mark `what` on one generation of a role. True only for the call that set it.
    fn mark(&self, role_key: &str, generation: u64, what: &str) -> bool;
    fn marked(&self, role_key: &str, generation: u64, what: &str) -> bool;
    fn unmark(&self, role_key: &str, generation: u64, what: &str);
    /// Store the first text of a new holder as its prompt file and return the path (empty: none).
    fn write_prompt(&self, _role_key: &str, _generation: u64, _text: &str) -> String {
        String::new()
    }
}

/// Runs the `done_when` command of an ephemeral brief and returns its exit code (`LIF-8`).
pub trait DoneWhen {
    fn exit_code(&self, command: &str) -> Res<i32>;
}

/// Seconds a `done_when` command may run before it counts as a failure.
pub const DONE_WHEN_TIMEOUT_SECS: u64 = 60;
/// Test override of the limit above.
pub const DONE_WHEN_TIMEOUT_VAR: &str = "ROLEKIT_DONE_WHEN_TIMEOUT_SECS";

/// `sh -c <command>` in `dir` (when given), with a time limit. A command over the limit is
/// killed with its process group and counts as exit `124`.
#[derive(Default)]
pub struct ShellDoneWhen {
    pub dir: Option<std::path::PathBuf>,
}

impl ShellDoneWhen {
    pub fn in_dir(dir: &std::path::Path) -> ShellDoneWhen {
        ShellDoneWhen {
            dir: Some(dir.to_path_buf()),
        }
    }
}

impl DoneWhen for ShellDoneWhen {
    fn exit_code(&self, command: &str) -> Res<i32> {
        use std::os::unix::process::CommandExt;
        use std::process::Stdio;
        let limit = std::env::var(DONE_WHEN_TIMEOUT_VAR)
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(DONE_WHEN_TIMEOUT_SECS);
        let mut c = std::process::Command::new("sh");
        c.arg("-c")
            .arg(command)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0);
        if let Some(d) = &self.dir {
            c.current_dir(d);
        }
        let mut child = match c.spawn() {
            Ok(ch) => ch,
            Err(e) => return fail(ERR, format!("done_when could not start: {e}")),
        };
        let end = std::time::Instant::now() + std::time::Duration::from_secs(limit);
        loop {
            match child.try_wait() {
                Ok(Some(s)) => return Ok(s.code().unwrap_or(1)),
                Ok(None) if std::time::Instant::now() < end => {
                    std::thread::sleep(std::time::Duration::from_millis(20))
                }
                Ok(None) => {
                    let _ = std::process::Command::new("kill")
                        .args(["-KILL", &format!("-{}", child.id())])
                        .status();
                    let _ = child.kill();
                    let _ = child.wait();
                    return Ok(124);
                }
                Err(e) => return fail(ERR, format!("done_when could not be read: {e}")),
            }
        }
    }
}

/// Role state files and notes under the home (`LIF-2`, `LIF-3`): `state/<role_key>.md` and
/// `notes/<role_key>/<generation>.md`. A read is bounded and never waits.
pub struct FileInputs {
    pub home: std::path::PathBuf,
}

/// Longest state file a cold start reads, in bytes.
pub const STATE_MAX: u64 = 32 * 1024;

fn read_bounded(path: &std::path::Path, max: u64) -> Option<String> {
    use std::io::Read;
    let mut buf = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(max)
        .read_to_end(&mut buf)
        .ok()?;
    let text = String::from_utf8_lossy(&buf).trim_end().to_string();
    (!text.is_empty()).then_some(text)
}

impl NoteSource for FileInputs {
    fn note(&self, role_key: &str, generation: u64) -> Option<String> {
        if !super::authority::valid_role_key(role_key) {
            return None;
        }
        let p = self
            .home
            .join("notes")
            .join(role_key)
            .join(format!("{generation}.md"));
        read_bounded(&p, super::rotate::NOTE_MAX as u64 * 2)
    }
}

impl FileInputs {
    fn mark_path(&self, role_key: &str, generation: u64, what: &str) -> std::path::PathBuf {
        let role = role_key.replace(['+', '/'], "_");
        self.home
            .join("tick-marks")
            .join(format!("{role}-gen{generation}.{what}"))
    }
}

impl RoleState for FileInputs {
    // A mark that cannot be written reads as already set: tick then holds and replaces nothing.
    fn mark(&self, role_key: &str, generation: u64, what: &str) -> bool {
        let path = self.mark_path(role_key, generation, what);
        let _ = std::fs::create_dir_all(self.home.join("tick-marks"));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(_) => true,
            Err(e) => {
                if e.kind() != std::io::ErrorKind::AlreadyExists {
                    eprintln!("rolekit: tick: mark {} not written: {e}", path.display());
                }
                false
            }
        }
    }

    fn marked(&self, role_key: &str, generation: u64, what: &str) -> bool {
        self.mark_path(role_key, generation, what).exists()
    }

    fn unmark(&self, role_key: &str, generation: u64, what: &str) {
        let _ = std::fs::remove_file(self.mark_path(role_key, generation, what));
    }

    fn read(&self, role_key: &str) -> Option<String> {
        if !super::authority::valid_role_key(role_key) {
            return None;
        }
        read_bounded(
            &self.home.join("state").join(format!("{role_key}.md")),
            STATE_MAX,
        )
    }

    fn spawn_spec(&self, role_key: &str) -> crate::adapters::SpawnSpec {
        let roster = crate::state::Roster::load(&self.home).ok();
        let Some(role) = roster
            .as_ref()
            .and_then(|r| r.roles.get(crate::key::role_type(role_key)))
        else {
            return Default::default();
        };
        crate::adapters::SpawnSpec {
            provider: role.provider.clone().unwrap_or_default(),
            model: role.model.clone().unwrap_or_default(),
            options: role
                .options
                .iter()
                .map(|(k, v)| match v {
                    serde_json::Value::String(t) => (k.clone(), t.clone()),
                    other => (k.clone(), other.to_string()),
                })
                .collect(),
            preset: role.permission_preset.clone().unwrap_or_default(),
            ..Default::default()
        }
    }

    fn pool_labels(&self, role_key: &str) -> Vec<String> {
        let found = || -> crate::error::Res<Option<crate::pools::Pool>> {
            let conn = crate::ledger::open(&self.home)?;
            match crate::pools::bound_pool(&conn, role_key)? {
                Some(name) => crate::pools::get_pool(&conn, &name),
                None => Ok(None),
            }
        };
        match found() {
            Ok(pool) => pool.map(|p| p.labels()).unwrap_or_default(),
            Err(e) => {
                eprintln!("rolekit: rotate: no pool labels for {role_key}: {}", e.msg);
                Vec::new()
            }
        }
    }

    fn write_prompt(&self, role_key: &str, generation: u64, text: &str) -> String {
        let dir = self.home.join("briefs");
        let path = dir.join(format!("{}-gen{generation}.md", role_key.replace('+', "_")));
        match std::fs::create_dir_all(&dir).and_then(|_| std::fs::write(&path, text)) {
            Ok(()) => path.display().to_string(),
            Err(e) => {
                eprintln!(
                    "rolekit: rotate: prompt file {} not written: {e}",
                    path.display()
                );
                String::new()
            }
        }
    }
}

#[derive(Default)]
pub struct FakeObserver {
    turn_blocked: Mutex<HashMap<String, bool>>,
    context: Mutex<HashMap<String, u64>>,
    failures: Mutex<HashMap<String, Failure>>,
}

impl FakeObserver {
    pub fn new() -> FakeObserver {
        FakeObserver::default()
    }
    pub fn cannot_take_turn(&self, session: &str) {
        self.turn_blocked
            .lock()
            .unwrap()
            .insert(session.into(), true);
    }
    pub fn set_failure(&self, session: &str, why: Failure) {
        self.failures.lock().unwrap().insert(session.into(), why);
    }
    pub fn recover(&self, session: &str) {
        self.turn_blocked.lock().unwrap().remove(session);
        self.failures.lock().unwrap().remove(session);
    }
    pub fn set_context(&self, session: &str, used: u64) {
        self.context.lock().unwrap().insert(session.into(), used);
    }
}

impl Observer for FakeObserver {
    fn observe(&self, session: &str) -> Res<Obs> {
        let blocked = self
            .turn_blocked
            .lock()
            .unwrap()
            .get(session)
            .copied()
            .unwrap_or(false);
        let context_used = self
            .context
            .lock()
            .unwrap()
            .get(session)
            .copied()
            .unwrap_or(0);
        Ok(Obs {
            context_used,
            can_take_turn: !blocked,
        })
    }
    fn failure(&self, session: &str) -> Failure {
        let known = self.failures.lock().unwrap().get(session).copied();
        known.unwrap_or(Failure::Other)
    }
}

/// Notes and state files held in memory, keyed by role key.
#[derive(Default)]
pub struct MemInputs {
    notes: Mutex<HashMap<String, String>>,
    state: Mutex<HashMap<String, String>>,
    marks: Mutex<std::collections::HashSet<(String, u64, String)>>,
}

impl MemInputs {
    pub fn new() -> MemInputs {
        MemInputs::default()
    }
    pub fn put_note(&self, role: &str, text: &str) {
        self.notes.lock().unwrap().insert(role.into(), text.into());
    }
    pub fn put_state(&self, role: &str, text: &str) {
        self.state.lock().unwrap().insert(role.into(), text.into());
    }
}

impl NoteSource for MemInputs {
    fn note(&self, role_key: &str, _generation: u64) -> Option<String> {
        self.notes.lock().unwrap().get(role_key).cloned()
    }
}

impl RoleState for MemInputs {
    fn read(&self, role_key: &str) -> Option<String> {
        self.state.lock().unwrap().get(role_key).cloned()
    }
    fn mark(&self, role_key: &str, generation: u64, what: &str) -> bool {
        let mark = (role_key.into(), generation, what.into());
        self.marks.lock().unwrap().insert(mark)
    }
    fn marked(&self, role_key: &str, generation: u64, what: &str) -> bool {
        let mark = (role_key.into(), generation, what.into());
        self.marks.lock().unwrap().contains(&mark)
    }
    fn unmark(&self, role_key: &str, generation: u64, what: &str) {
        let mark = (role_key.into(), generation, what.into());
        self.marks.lock().unwrap().remove(&mark);
    }
}

/// Exit codes by command text; an unknown command exits `1`.
#[derive(Default)]
pub struct FakeDone(pub HashMap<String, i32>);

impl DoneWhen for FakeDone {
    fn exit_code(&self, command: &str) -> Res<i32> {
        Ok(self.0.get(command).copied().unwrap_or(1))
    }
}
