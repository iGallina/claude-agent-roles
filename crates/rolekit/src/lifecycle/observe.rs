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

pub trait Observer {
    fn observe(&self, session: &str) -> Res<Obs>;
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
}

/// Runs the `done_when` command of an ephemeral brief and returns its exit code (`LIF-8`).
pub trait DoneWhen {
    fn exit_code(&self, command: &str) -> Res<i32>;
}

/// `sh -c <command>`.
pub struct ShellDoneWhen;

impl DoneWhen for ShellDoneWhen {
    fn exit_code(&self, command: &str) -> Res<i32> {
        match std::process::Command::new("sh")
            .arg("-c")
            .arg(command)
            .status()
        {
            Ok(s) => Ok(s.code().unwrap_or(1)),
            Err(e) => fail(ERR, format!("done_when could not start: {e}")),
        }
    }
}

#[derive(Default)]
pub struct FakeObserver {
    turn_blocked: Mutex<HashMap<String, bool>>,
    context: Mutex<HashMap<String, u64>>,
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
}

/// Notes and state files held in memory, keyed by role key.
#[derive(Default)]
pub struct MemInputs {
    notes: Mutex<HashMap<String, String>>,
    state: Mutex<HashMap<String, String>>,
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
}

/// Exit codes by command text; an unknown command exits `1`.
#[derive(Default)]
pub struct FakeDone(pub HashMap<String, i32>);

impl DoneWhen for FakeDone {
    fn exit_code(&self, command: &str) -> Res<i32> {
        Ok(self.0.get(command).copied().unwrap_or(1))
    }
}
