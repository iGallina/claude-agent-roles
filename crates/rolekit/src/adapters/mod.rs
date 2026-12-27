//! Adapters (SPEC Section 13): the six runner calls `spawn`, `send`, `list`, `inspect`, `archive`
//! and `observe`, a capability declaration with a pinned runner version (`ADP-1`), a conformance
//! suite (`ADP-2`) and an in-memory `fake`. The `paseo` and `cli` adapters live in submodules.
//!
//! This trait is shaped by SPEC Section 13 and is owned by this lane. The older `runner::Runner`
//! keeps serving the key commands until the lease lane wires both together at rebase.
pub mod cli;
pub mod paseo;

use crate::error::{DRIFT, Res, fail, refuse_why};
use crate::key;
use crate::runner::Agent;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::Mutex;

/// The six verbs that carry a capability level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Verb {
    Spawn,
    Send,
    Report,
    Rotate,
    Archive,
    Gate,
}

pub const VERBS: [Verb; 6] = [
    Verb::Spawn,
    Verb::Send,
    Verb::Report,
    Verb::Rotate,
    Verb::Archive,
    Verb::Gate,
];

impl Verb {
    pub fn name(self) -> &'static str {
        match self {
            Verb::Spawn => "spawn",
            Verb::Send => "send",
            Verb::Report => "report",
            Verb::Rotate => "rotate",
            Verb::Archive => "archive",
            Verb::Gate => "gate",
        }
    }
}

/// `enforced`: a harness hook denies a call that skips `rolekit`. `detected`: `tick` finds the
/// effect in one tick and raises one alarm. `open`: neither.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Enforced,
    Detected,
    Open,
}

impl Level {
    pub fn name(self) -> &'static str {
        match self {
            Level::Enforced => "enforced",
            Level::Detected => "detected",
            Level::Open => "open",
        }
    }
}

/// What one adapter declares: the runner it pins and one level for each verb (`ADP-1`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Capabilities {
    pub adapter: &'static str,
    /// The runner version that this adapter was written against. Never empty.
    pub runner_version: &'static str,
    levels: [Level; 6],
}

impl Capabilities {
    /// `levels` follow the order of [`VERBS`].
    pub fn new(
        adapter: &'static str,
        runner_version: &'static str,
        levels: [Level; 6],
    ) -> Capabilities {
        Capabilities {
            adapter,
            runner_version,
            levels,
        }
    }

    pub fn level(&self, v: Verb) -> Level {
        self.levels[v as usize]
    }

    pub fn all_enforced(&self) -> bool {
        self.levels.iter().all(|l| *l == Level::Enforced)
    }
}

/// Input of `spawn`: role spec, provider, model, options, permission preset, labels, prompt path.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SpawnSpec {
    pub role: String,
    pub provider: String,
    pub model: String,
    pub options: BTreeMap<String, String>,
    pub preset: String,
    /// Must carry `role=`, `spawned_by_role=` and `scope=` (`RUN-2`).
    pub labels: Vec<String>,
    pub prompt_path: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    pub id: String,
    pub labels: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Inspected {
    pub state: Agent,
    pub context_size: u64,
    pub turn_healthy: bool,
    /// Age in seconds of the oldest open permission prompt, if one is open.
    pub open_prompt_age_secs: Option<u64>,
    pub labels: Vec<String>,
}

/// One event that `observe` returns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Obs {
    TurnFailure {
        session: String,
    },
    /// A session was archived outside `rolekit`.
    ManualArchive {
        session: String,
    },
    PermissionPrompt {
        session: String,
        age_secs: u64,
        call: String,
    },
    UnsupportedModel {
        model: String,
    },
    /// A session exited and filed no report.
    ExitNoReport {
        session: String,
    },
}

pub trait Adapter {
    fn capabilities(&self) -> Capabilities;
    /// The untested runner version explicitly allowed by the operator, when one is in use.
    fn untested_version(&self) -> Option<&str> {
        None
    }
    /// Start a session. The adapter sets `ROLEKIT_SESSION` to the new id in its environment.
    fn spawn(&self, spec: &SpawnSpec) -> Res<String>;
    fn send(&self, id: &str, text: &str) -> Res<()>;
    /// Idempotent delivery keyed by `delivery_id` (`MSG-2`). A repeat with the same
    /// `(id, delivery_id)` succeeds without delivering twice.
    fn send_with_id(&self, id: &str, text: &str, delivery_id: &str) -> Res<()> {
        let _ = delivery_id;
        self.send(id, text)
    }
    /// Live sessions with their labels.
    fn list(&self) -> Res<Vec<Listed>>;
    /// The turn state of each session the harness lists (`Runner::turn_states`).
    fn turn_states(&self) -> Res<Vec<(String, crate::ledger::wake::Busy)>> {
        Ok(vec![])
    }
    fn inspect(&self, id: &str) -> Res<Inspected>;
    /// What the watch rules read of a session (`Runner::view`).
    fn view(&self, id: &str) -> Res<Option<crate::digest::watch::SessionView>> {
        let _ = id;
        Ok(None)
    }
    /// Whether `text` reached the session at or after `since`; `None`: this adapter cannot say.
    fn landed(&self, id: &str, text: &str, since: f64) -> Res<Option<bool>> {
        let _ = (id, text, since);
        Ok(None)
    }
    /// Archiving an archived session is not an error.
    fn archive(&self, id: &str) -> Res<()>;
    /// Archive a session that a failed spawn or rotation just started: it may be running.
    fn discard(&self, id: &str) -> Res<()> {
        self.archive(id)
    }
    /// Events after `cursor`, and the next cursor. Observing from the next cursor repeats nothing.
    fn observe(&self, cursor: u64) -> Res<(Vec<Obs>, u64)>;
    /// The events of `observe` alone, with none of the turn checks that `observe` may run.
    fn events(&self, cursor: u64) -> Res<(Vec<Obs>, u64)> {
        self.observe(cursor)
    }
    /// Add or replace labels on a live session. Adapters without mutable labels may ignore.
    fn set_labels(&self, _id: &str, _labels: &[String]) -> Res<()> {
        Ok(())
    }
}

/// The labels that every spawn carries (`RUN-2`).
pub const REQUIRED_LABELS: [&str; 3] = ["role", "spawned_by_role", "scope"];

/// Refuse a spawn whose labels miss `role`, `spawned_by_role` or `scope` (`RUN-2`).
pub fn check_labels(spec: &SpawnSpec) -> Res<()> {
    for need in REQUIRED_LABELS {
        let ok = spec.labels.iter().any(|l| {
            l.split_once('=')
                .is_some_and(|(k, v)| k == need && !v.is_empty())
        });
        if !ok {
            return refuse_why(
                "RUN-2",
                format!("spawn needs the label {need}=<value>"),
                "rolekit spawn --role <role-key>",
            );
        }
    }
    Ok(())
}

/// In-memory adapter for tests and drills (`RUN-1`). Every verb is `enforced`: nothing outside
/// `rolekit` can reach it.
pub struct FakeAdapter {
    world: Mutex<FakeWorld>,
    /// Each spawned session exits at once with no report (the conformance exit probe).
    exit_on_spawn: bool,
}

#[derive(Default)]
struct FakeWorld {
    next: u64,
    agents: BTreeMap<String, FakeRec>,
    events: Vec<Obs>,
}

#[derive(Default)]
struct FakeRec {
    labels: Vec<String>,
    archived: bool,
    inbox: Vec<String>,
    delivered_ids: Vec<String>,
}

impl FakeAdapter {
    pub fn new() -> FakeAdapter {
        FakeAdapter {
            world: Mutex::new(FakeWorld::default()),
            exit_on_spawn: false,
        }
    }

    /// An adapter whose sessions exit at once with no report (`observe` emits `ExitNoReport`).
    pub fn exiting() -> FakeAdapter {
        FakeAdapter {
            exit_on_spawn: true,
            ..FakeAdapter::new()
        }
    }

    /// Queue an observation for `observe`.
    pub fn push_obs(&self, o: Obs) {
        self.world.lock().unwrap().events.push(o);
    }

    pub fn inbox(&self, id: &str) -> Vec<String> {
        self.world
            .lock()
            .unwrap()
            .agents
            .get(id)
            .map(|r| r.inbox.clone())
            .unwrap_or_default()
    }
}

impl Default for FakeAdapter {
    fn default() -> Self {
        FakeAdapter::new()
    }
}

impl Adapter for FakeAdapter {
    fn capabilities(&self) -> Capabilities {
        Capabilities::new("fake", "in-memory-1", [Level::Enforced; 6])
    }

    fn spawn(&self, spec: &SpawnSpec) -> Res<String> {
        check_labels(spec)?;
        let mut w = self.world.lock().unwrap();
        w.next += 1;
        let id = crate::runner::fake_id(w.next);
        let exit_now = self.exit_on_spawn;
        w.agents.insert(
            id.clone(),
            FakeRec {
                labels: spec.labels.clone(),
                archived: exit_now,
                ..FakeRec::default()
            },
        );
        if exit_now {
            w.events.push(Obs::ExitNoReport {
                session: id.clone(),
            });
        }
        Ok(id)
    }

    fn send(&self, id: &str, text: &str) -> Res<()> {
        self.send_with_id(id, text, "")
    }

    fn send_with_id(&self, id: &str, text: &str, delivery_id: &str) -> Res<()> {
        let mut w = self.world.lock().unwrap();
        match w.agents.get_mut(id) {
            Some(r) if !r.archived => {
                if !delivery_id.is_empty() && r.delivered_ids.iter().any(|d| d == delivery_id) {
                    return Ok(());
                }
                if !delivery_id.is_empty() {
                    r.delivered_ids.push(delivery_id.to_string());
                }
                r.inbox.push(text.to_string());
                Ok(())
            }
            Some(_) => fail(DRIFT, format!("session {id} is archived")),
            None => fail(DRIFT, format!("session {id} not found")),
        }
    }

    fn list(&self) -> Res<Vec<Listed>> {
        let w = self.world.lock().unwrap();
        Ok(w.agents
            .iter()
            .filter(|(_, r)| !r.archived)
            .map(|(id, r)| Listed {
                id: id.clone(),
                labels: r.labels.clone(),
            })
            .collect())
    }

    fn inspect(&self, id: &str) -> Res<Inspected> {
        let w = self.world.lock().unwrap();
        Ok(match w.agents.get(id) {
            None => Inspected {
                state: Agent::NotFound,
                context_size: 0,
                turn_healthy: false,
                open_prompt_age_secs: None,
                labels: vec![],
            },
            Some(r) => Inspected {
                state: if r.archived {
                    Agent::Archived
                } else {
                    Agent::Live
                },
                context_size: r.inbox.iter().map(|m| m.len() as u64).sum(),
                turn_healthy: !r.archived,
                open_prompt_age_secs: None,
                labels: r.labels.clone(),
            },
        })
    }

    fn archive(&self, id: &str) -> Res<()> {
        let mut w = self.world.lock().unwrap();
        match w.agents.get_mut(id) {
            Some(r) => {
                r.archived = true;
                Ok(())
            }
            None => fail(DRIFT, format!("session {id} not found")),
        }
    }

    fn observe(&self, cursor: u64) -> Res<(Vec<Obs>, u64)> {
        let w = self.world.lock().unwrap();
        let from = (cursor as usize).min(w.events.len());
        Ok((w.events[from..].to_vec(), w.events.len() as u64))
    }

    fn set_labels(&self, id: &str, labels: &[String]) -> Res<()> {
        let mut w = self.world.lock().unwrap();
        match w.agents.get_mut(id) {
            Some(r) if !r.archived => {
                for l in labels {
                    let name = l.split('=').next().unwrap_or(l);
                    r.labels.retain(|x| x.split('=').next() != Some(name));
                    r.labels.push(l.clone());
                }
                Ok(())
            }
            Some(_) => fail(DRIFT, format!("session {id} is archived")),
            None => fail(DRIFT, format!("session {id} not found")),
        }
    }
}

/// The conformance suite (`ADP-2`): the six calls behave the same on every adapter. Returns the
/// first deviation. `exiter` is an adapter of the same kind whose sessions exit at once with no
/// report: it proves `observe` emits `ExitNoReport` (`ADP-2`).
pub fn conformance(a: &dyn Adapter, exiter: &dyn Adapter) -> Result<(), String> {
    let caps = a.capabilities();
    if caps.runner_version.is_empty() {
        return Err("ADP-1: the adapter pins no runner version".into());
    }
    let spec = SpawnSpec {
        role: "worker".into(),
        provider: "test".into(),
        model: "test".into(),
        labels: vec![
            "role=worker+conf".into(),
            "spawned_by_role=pm+conf".into(),
            "scope=conf".into(),
        ],
        ..SpawnSpec::default()
    };
    let bad = SpawnSpec {
        labels: vec!["role=worker+conf".into()],
        ..spec.clone()
    };
    if a.spawn(&bad).is_ok() {
        return Err("RUN-2: spawn accepted labels without spawned_by_role and scope".into());
    }
    let id = a.spawn(&spec).map_err(|e| format!("spawn: {e}"))?;
    if !key::is_agent_id(&id) {
        return Err("spawn returned an id that is not a session id".into());
    }
    let i = a.inspect(&id).map_err(|e| format!("inspect: {e}"))?;
    if i.state != Agent::Live {
        return Err(format!("inspect after spawn: {:?}, wanted Live", i.state));
    }
    for l in &spec.labels {
        if !i.labels.contains(l) {
            return Err(format!("RUN-2: label {l} missing after spawn"));
        }
    }
    let listed = a.list().map_err(|e| format!("list: {e}"))?;
    if !listed.iter().any(|x| x.id == id) {
        return Err("list does not show the new session".into());
    }
    a.send(&id, "hello")
        .map_err(|e| format!("send to a live session: {e}"))?;
    let (_, c1) = a.observe(0).map_err(|e| format!("observe: {e}"))?;
    let (again, c2) = a
        .observe(c1)
        .map_err(|e| format!("observe from the next cursor: {e}"))?;
    if !again.is_empty() || c2 < c1 {
        return Err("observe from the next cursor repeated events or moved the cursor back".into());
    }
    a.archive(&id).map_err(|e| format!("archive: {e}"))?;
    a.archive(&id).map_err(|e| format!("archive twice: {e}"))?;
    if a.inspect(&id).map_err(|e| format!("inspect: {e}"))?.state == Agent::Live {
        return Err("inspect after archive: still Live".into());
    }
    if a.list()
        .map_err(|e| format!("list: {e}"))?
        .iter()
        .any(|x| x.id == id)
    {
        return Err("list shows an archived session".into());
    }
    if a.send(&id, "late").is_ok() {
        return Err("send to an archived session was accepted".into());
    }

    // F-75: a session that exits with no report shows up in `observe`.
    let probe_id = exiter
        .spawn(&spec)
        .map_err(|e| format!("conformance exit probe spawn: {e}"))?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while std::time::Instant::now() < deadline {
        let gone = exiter
            .inspect(&probe_id)
            .map(|x| x.state != Agent::Live)
            .unwrap_or(false);
        if gone {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(30));
    }
    let (obs, c3) = exiter
        .observe(0)
        .map_err(|e| format!("observe after exit: {e}"))?;
    if !obs
        .iter()
        .any(|o| matches!(o, Obs::ExitNoReport { session } if session == &probe_id))
    {
        return Err(format!(
            "ADP-2: observe emitted no exit_no_report event for {probe_id} (got {obs:?})"
        ));
    }
    let (repeat, c4) = exiter
        .observe(c3)
        .map_err(|e| format!("observe repeat check: {e}"))?;
    if !repeat.is_empty() || c4 < c3 {
        return Err("observe repeated events after cursor advance".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::NONE;

    #[test]
    fn fake_passes_conformance() {
        assert_eq!(
            conformance(&FakeAdapter::new(), &FakeAdapter::exiting()),
            Ok(())
        );
    }

    #[test]
    fn every_adapter_declares_six_levels_and_pins_a_version() {
        let c = FakeAdapter::new().capabilities();
        for v in VERBS {
            assert_eq!(c.level(v), Level::Enforced);
        }
        assert!(!c.runner_version.is_empty());
        assert_eq!(
            VERBS.map(Verb::name),
            ["spawn", "send", "report", "rotate", "archive", "gate"]
        );
    }

    #[test]
    fn spawn_refuses_missing_labels_with_the_requirement_id() {
        let e = FakeAdapter::new()
            .spawn(&SpawnSpec {
                labels: vec!["role=a".into()],
                ..Default::default()
            })
            .unwrap_err();
        assert_eq!(e.code, NONE);
        assert!(e.msg.contains("RUN-2"));
    }

    #[test]
    fn observe_never_repeats_an_event() {
        let f = FakeAdapter::new();
        f.push_obs(Obs::UnsupportedModel { model: "m".into() });
        let (a, c) = f.observe(0).unwrap();
        assert_eq!(a.len(), 1);
        assert!(f.observe(c).unwrap().0.is_empty());
        f.push_obs(Obs::UnsupportedModel { model: "n".into() });
        assert_eq!(f.observe(c).unwrap().0.len(), 1);
    }
}
