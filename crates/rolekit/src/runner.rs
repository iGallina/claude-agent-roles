//! The runner interface: six calls between `rolekit` and a harness. Only the `fake` adapter ships here.
//! The fake keeps its agents in memory; with a path it also persists them, so separate CLI runs
//! share one world.
pub use crate::adapters::{Capabilities, Inspected, Obs, SpawnSpec};
use crate::digest::watch::SessionView;
use crate::error::{DRIFT, Res, fail};
use crate::ledger::wake::Busy;
use crate::store::write_atomic;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Mutex;

/// In the message of a send that passed its time limit: the text may have arrived.
pub const TIMED_OUT: &str = "send timed out";
pub const RUNNER_VAR: &str = "ROLEKIT_RUNNER";
const FAKE_FILE: &str = "fake-runner.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Agent {
    Live,
    Archived,
    NotFound,
}

pub trait Runner {
    /// Start a session with these labels. Returns its id.
    fn spawn(&self, labels: &[String]) -> Res<String>;
    /// Start a session from a full spawn spec: role, provider, model, options, permission preset,
    /// labels, and prompt path (SPEC Section 13 call 1; F-63).
    fn spawn_spec(&self, spec: &SpawnSpec) -> Res<String> {
        self.spawn(&spec.labels)
    }
    /// Deliver text to a live session.
    fn send(&self, id: &str, text: &str) -> Res<()>;
    /// Deliver text with a caller-supplied `delivery_id` (MSG-2; F-27). A repeat with the same
    /// `(id, delivery_id)` succeeds without delivering twice.
    fn send_with_id(&self, id: &str, text: &str, delivery_id: &str) -> Res<()> {
        let _ = delivery_id;
        self.send(id, text)
    }
    /// Ids of the live sessions that carry every one of `labels`.
    fn list(&self, labels: &[String]) -> Res<Vec<String>>;
    /// Archive a session. Archiving an archived session is not an error.
    fn archive(&self, id: &str) -> Res<()>;
    /// Archive a session that a failed spawn or rotation just started: it may be running.
    fn discard(&self, id: &str) -> Res<()> {
        self.archive(id)
    }
    /// `(session, turn state)` of each session the runner can see in one read. A runner that
    /// cannot tell returns nothing: the recorded state stays.
    fn turn_states(&self) -> Res<Vec<(String, Busy)>> {
        Ok(vec![])
    }
    /// What the watch rules read of a session; `None`: this runner cannot say.
    fn view(&self, id: &str) -> Res<Option<SessionView>> {
        let _ = id;
        Ok(None)
    }
    /// Whether `text` reached the session at or after `since`; `None`: this runner cannot say.
    fn landed(&self, id: &str, text: &str, since: f64) -> Res<Option<bool>> {
        let _ = (id, text, since);
        Ok(None)
    }
    /// State of one session.
    fn inspect(&self, id: &str) -> Res<Agent>;
    /// Detailed session state: context size, turn health, open prompt age, labels (SPEC Section 13 call 4).
    fn inspect_detail(&self, id: &str) -> Res<Inspected> {
        let state = self.inspect(id)?;
        Ok(Inspected {
            state,
            context_size: 0,
            turn_healthy: state == Agent::Live,
            open_prompt_age_secs: None,
            labels: vec![],
        })
    }
    /// Add labels to a live session. A label with an existing `name=` prefix replaces it.
    fn labels(&self, id: &str, labels: &[String]) -> Res<()>;
    /// Call 6 (SPEC Section 13): events after `cursor`, and the next cursor. An adapter with no
    /// event source returns none and keeps the cursor.
    fn observe(&self, cursor: u64) -> Res<(Vec<Obs>, u64)> {
        Ok((vec![], cursor))
    }
    /// The events of `observe` alone, with none of the turn checks that `observe` may run.
    fn events(&self, cursor: u64) -> Res<(Vec<Obs>, u64)> {
        self.observe(cursor)
    }
    /// Capability levels and pinned runner version for this runner (ADP-1, ADP-4).
    fn capabilities(&self) -> Capabilities {
        crate::adapters::Adapter::capabilities(&crate::adapters::FakeAdapter::new())
    }
    fn untested_version(&self) -> Option<&str> {
        None
    }
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Rec {
    labels: Vec<String>,
    archived: bool,
    #[serde(default)]
    inbox: Vec<String>,
    /// Context the session has used; a test sets it in `fake-runner.json`.
    #[serde(default)]
    context_used: u64,
    /// Delivery ids already accepted for this session (MSG-2).
    #[serde(default)]
    delivered_ids: Vec<String>,
    /// Spawn specification recorded by `spawn_spec` (F-63).
    #[serde(default)]
    spec: Option<SpawnSpec>,
    /// Whether the session can take a turn (LIF-8); defaults to true.
    #[serde(default = "default_true")]
    turn_healthy: bool,
    /// Age in seconds of an open permission prompt, if any (PRE-2).
    #[serde(default)]
    open_prompt_age_secs: Option<u64>,
    /// A turn is in progress: a plain archive is refused, `discard` is not.
    #[serde(default)]
    running: bool,
}

impl Default for Rec {
    fn default() -> Self {
        Rec {
            labels: Vec::new(),
            archived: false,
            inbox: Vec::new(),
            context_used: 0,
            delivered_ids: Vec::new(),
            spec: None,
            turn_healthy: true,
            open_prompt_age_secs: None,
            running: false,
        }
    }
}

/// One recorded event of the fake, for `observe`.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct FakeEvent {
    kind: String,
    #[serde(default)]
    session: String,
    #[serde(default)]
    age_secs: Option<u64>,
    #[serde(default)]
    call: Option<String>,
    #[serde(default)]
    model: Option<String>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct World {
    next: u64,
    /// Calls that start model work: `spawn` and `send`.
    #[serde(default)]
    wakes: u64,
    agents: BTreeMap<String, Rec>,
    #[serde(default)]
    events: Vec<FakeEvent>,
    /// What `view` returns for a session; a test sets it.
    #[serde(default)]
    views: BTreeMap<String, SessionView>,
}

/// In-memory adapter. `Fake::in_memory()` for unit tests; `Fake::persisted(home)` for the CLI.
pub struct Fake {
    world: Mutex<World>,
    path: Option<PathBuf>,
}

/// An id in the 8-4-4-4-12 hex shape, built from a counter.
pub fn fake_id(n: u64) -> String {
    format!("{:08x}-0000-0000-0000-{:012x}", n, n)
}

impl Fake {
    pub fn in_memory() -> Fake {
        Fake {
            world: Mutex::new(World::default()),
            path: None,
        }
    }

    pub fn persisted(home: &std::path::Path) -> Res<Fake> {
        let path = home.join(FAKE_FILE);
        let world = match std::fs::read_to_string(&path) {
            Ok(t) => serde_json::from_str(&t)
                .or_else(|e| fail(DRIFT, format!("{} is corrupt: {e}", path.display())))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => World::default(),
            Err(e) => return fail(DRIFT, format!("{} unreadable: {e}", path.display())),
        };
        Ok(Fake {
            world: Mutex::new(world),
            path: Some(home.to_path_buf()),
        })
    }

    /// Count of model wakes so far: each `spawn` and each `send`. A monitor never wakes a model.
    pub fn wakes(&self) -> u64 {
        self.world.lock().unwrap().wakes
    }

    /// The environment variable the adapter sets in a session at `spawn`: `ROLEKIT_SESSION=<id>`.
    pub fn session_env(&self, id: &str) -> Option<(String, String)> {
        self.world
            .lock()
            .unwrap()
            .agents
            .contains_key(id)
            .then(|| ("ROLEKIT_SESSION".to_string(), id.to_string()))
    }

    /// Messages that `send` delivered to `id`, oldest first.
    pub fn inbox(&self, id: &str) -> Vec<String> {
        self.world
            .lock()
            .unwrap()
            .agents
            .get(id)
            .map(|r| r.inbox.clone())
            .unwrap_or_default()
    }

    /// Context the session has used (0 when unknown).
    pub fn context_used(&self, id: &str) -> u64 {
        self.world
            .lock()
            .unwrap()
            .agents
            .get(id)
            .map_or(0, |r| r.context_used)
    }

    /// The `SpawnSpec` recorded when `id` was started via `spawn_spec`, if any.
    pub fn spawn_spec_of(&self, id: &str) -> Option<SpawnSpec> {
        self.world
            .lock()
            .unwrap()
            .agents
            .get(id)
            .and_then(|r| r.spec.clone())
    }

    /// Delivery ids accepted by `send_with_id` for `id`, oldest first.
    pub fn delivered_ids(&self, id: &str) -> Vec<String> {
        self.world
            .lock()
            .unwrap()
            .agents
            .get(id)
            .map(|r| r.delivered_ids.clone())
            .unwrap_or_default()
    }

    /// Test hook: the last turn of a session failed, or it can take a turn again.
    pub fn set_turn_healthy(&self, id: &str, healthy: bool) -> Res<()> {
        let mut w = self.world.lock().unwrap();
        Fake::live(&mut w, id)?.turn_healthy = healthy;
        self.save(&w)
    }

    /// Test hook: a turn of the session is in progress, or it ended.
    pub fn set_running(&self, id: &str, running: bool) -> Res<()> {
        let mut w = self.world.lock().unwrap();
        Fake::live(&mut w, id)?.running = running;
        self.save(&w)
    }

    /// Record an event that `observe` will serve: `turn_failure`, `manual_archive`,
    /// `exit_no_report`, `permission_prompt` or `unsupported_model` (F-78).
    pub fn push_event(&self, kind: &str, session: &str) -> Res<()> {
        let mut w = self.world.lock().unwrap();
        let (sess, model) = if kind == "unsupported_model" {
            (String::new(), Some(session.to_string()))
        } else {
            (session.to_string(), None)
        };
        w.events.push(FakeEvent {
            kind: kind.into(),
            session: sess,
            age_secs: None,
            call: None,
            model,
        });
        self.save(&w)
    }

    /// Record a structured observation for `observe` (RUN-1, F-78).
    pub fn push_obs(&self, obs: Obs) -> Res<()> {
        let mut w = self.world.lock().unwrap();
        let ev = match obs {
            Obs::TurnFailure { session } => FakeEvent {
                kind: "turn_failure".into(),
                session,
                age_secs: None,
                call: None,
                model: None,
            },
            Obs::ManualArchive { session } => FakeEvent {
                kind: "manual_archive".into(),
                session,
                age_secs: None,
                call: None,
                model: None,
            },
            Obs::PermissionPrompt {
                session,
                age_secs,
                call,
            } => FakeEvent {
                kind: "permission_prompt".into(),
                session,
                age_secs: Some(age_secs),
                call: Some(call),
                model: None,
            },
            Obs::UnsupportedModel { model } => FakeEvent {
                kind: "unsupported_model".into(),
                session: String::new(),
                age_secs: None,
                call: None,
                model: Some(model),
            },
            Obs::ExitNoReport { session } => FakeEvent {
                kind: "exit_no_report".into(),
                session,
                age_secs: None,
                call: None,
                model: None,
            },
        };
        w.events.push(ev);
        self.save(&w)
    }

    /// Sets what `view` returns for `id`.
    pub fn set_view(&self, id: &str, view: SessionView) -> Res<()> {
        let mut w = self.world.lock().unwrap();
        w.views.insert(id.to_string(), view);
        self.save(&w)
    }

    fn save(&self, w: &World) -> Res<()> {
        let Some(dir) = &self.path else { return Ok(()) };
        std::fs::create_dir_all(dir).or_else(|e| fail(DRIFT, format!("{}: {e}", dir.display())))?;
        write_atomic(
            dir,
            FAKE_FILE,
            &serde_json::to_vec_pretty(w).expect("world serializes"),
        )
    }

    fn live<'a>(w: &'a mut World, id: &str) -> Res<&'a mut Rec> {
        match w.agents.get_mut(id) {
            Some(r) if !r.archived => Ok(r),
            Some(_) => fail(DRIFT, format!("agent {id} is archived")),
            None => fail(DRIFT, format!("agent {id} not found")),
        }
    }
}

impl Runner for Fake {
    fn view(&self, id: &str) -> Res<Option<SessionView>> {
        Ok(self.world.lock().unwrap().views.get(id).cloned())
    }

    fn spawn(&self, labels: &[String]) -> Res<String> {
        let mut w = self.world.lock().unwrap();
        w.next += 1;
        w.wakes += 1;
        let id = fake_id(w.next);
        w.agents.insert(
            id.clone(),
            Rec {
                labels: labels.to_vec(),
                ..Rec::default()
            },
        );
        self.save(&w)?;
        Ok(id)
    }

    fn spawn_spec(&self, spec: &SpawnSpec) -> Res<String> {
        let mut w = self.world.lock().unwrap();
        w.next += 1;
        w.wakes += 1;
        let id = fake_id(w.next);
        w.agents.insert(
            id.clone(),
            Rec {
                labels: spec.labels.clone(),
                spec: Some(spec.clone()),
                ..Rec::default()
            },
        );
        self.save(&w)?;
        Ok(id)
    }

    fn send(&self, id: &str, text: &str) -> Res<()> {
        self.send_with_id(id, text, "")
    }

    fn send_with_id(&self, id: &str, text: &str, delivery_id: &str) -> Res<()> {
        let mut w = self.world.lock().unwrap();
        let rec = Fake::live(&mut w, id)?;
        if !delivery_id.is_empty() && rec.delivered_ids.iter().any(|d| d == delivery_id) {
            return Ok(());
        }
        // A repeated text is one delivery: the ledger text names the row id (MSG-2).
        if delivery_id.is_empty()
            && text.starts_with("rolekit row ")
            && rec.inbox.iter().any(|t| t == text)
        {
            return Ok(());
        }
        if !delivery_id.is_empty() {
            rec.delivered_ids.push(delivery_id.to_string());
        }
        rec.inbox.push(text.to_string());
        w.wakes += 1;
        self.save(&w)
    }

    fn list(&self, labels: &[String]) -> Res<Vec<String>> {
        let w = self.world.lock().unwrap();
        Ok(w.agents
            .iter()
            .filter(|(_, r)| !r.archived && labels.iter().all(|l| r.labels.contains(l)))
            .map(|(id, _)| id.clone())
            .collect())
    }

    fn archive(&self, id: &str) -> Res<()> {
        let mut w = self.world.lock().unwrap();
        match w.agents.get_mut(id) {
            Some(r) if r.running && !r.archived => {
                return fail(
                    DRIFT,
                    format!("agent {id} is running; a plain archive is refused"),
                );
            }
            Some(r) => r.archived = true,
            None => return fail(DRIFT, format!("agent {id} not found")),
        }
        self.save(&w)
    }

    fn discard(&self, id: &str) -> Res<()> {
        let mut w = self.world.lock().unwrap();
        match w.agents.get_mut(id) {
            Some(r) => (r.archived, r.running) = (true, false),
            None => return fail(DRIFT, format!("agent {id} not found")),
        }
        self.save(&w)
    }

    fn inspect(&self, id: &str) -> Res<Agent> {
        let w = self.world.lock().unwrap();
        Ok(match w.agents.get(id) {
            None => Agent::NotFound,
            Some(r) if r.archived => Agent::Archived,
            Some(_) => Agent::Live,
        })
    }

    fn inspect_detail(&self, id: &str) -> Res<Inspected> {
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
                context_size: r.context_used,
                turn_healthy: !r.archived && r.turn_healthy,
                open_prompt_age_secs: r.open_prompt_age_secs,
                labels: r.labels.clone(),
            },
        })
    }

    fn observe(&self, cursor: u64) -> Res<(Vec<crate::adapters::Obs>, u64)> {
        use crate::adapters::Obs;
        let w = self.world.lock().unwrap();
        let from = (cursor as usize).min(w.events.len());
        let out = w.events[from..]
            .iter()
            .filter_map(|e| {
                let session = e.session.clone();
                Some(match e.kind.as_str() {
                    "turn_failure" => Obs::TurnFailure { session },
                    "manual_archive" => Obs::ManualArchive { session },
                    "permission_prompt" => Obs::PermissionPrompt {
                        session,
                        age_secs: e.age_secs.unwrap_or(0),
                        call: e.call.clone().unwrap_or_default(),
                    },
                    "unsupported_model" => Obs::UnsupportedModel {
                        model: e.model.clone().unwrap_or(session),
                    },
                    "exit_no_report" => Obs::ExitNoReport { session },
                    _ => return None,
                })
            })
            .collect();
        Ok((out, w.events.len() as u64))
    }

    fn labels(&self, id: &str, labels: &[String]) -> Res<()> {
        let mut w = self.world.lock().unwrap();
        let r = Fake::live(&mut w, id)?;
        for l in labels {
            let name = l.split('=').next().unwrap_or(l);
            r.labels.retain(|x| x.split('=').next() != Some(name));
            r.labels.push(l.clone());
        }
        self.save(&w)
    }
}

/// Bridge any [`crate::adapters::Adapter`] into the [`Runner`] trait used by the CLI (`F-66`).
pub struct AdapterRunner<A: crate::adapters::Adapter> {
    inner: A,
}

impl<A: crate::adapters::Adapter> AdapterRunner<A> {
    pub fn new(inner: A) -> AdapterRunner<A> {
        AdapterRunner { inner }
    }
}

impl<A: crate::adapters::Adapter> Runner for AdapterRunner<A> {
    fn view(&self, id: &str) -> Res<Option<SessionView>> {
        self.inner.view(id)
    }

    fn landed(&self, id: &str, text: &str, since: f64) -> Res<Option<bool>> {
        self.inner.landed(id, text, since)
    }

    fn spawn(&self, labels: &[String]) -> Res<String> {
        let mut lbls = labels.to_vec();
        if !lbls.iter().any(|l| l.starts_with("role=")) {
            lbls.push("role=worker".into());
        }
        if !lbls.iter().any(|l| l.starts_with("spawned_by_role=")) {
            lbls.push("spawned_by_role=operator".into());
        }
        if !lbls.iter().any(|l| l.starts_with("scope=")) {
            lbls.push("scope=default".into());
        }
        let spec = SpawnSpec {
            labels: lbls,
            ..SpawnSpec::default()
        };
        self.inner.spawn(&spec)
    }

    fn spawn_spec(&self, spec: &SpawnSpec) -> Res<String> {
        self.inner.spawn(spec)
    }

    fn send(&self, id: &str, text: &str) -> Res<()> {
        self.inner.send(id, text)
    }

    fn send_with_id(&self, id: &str, text: &str, delivery_id: &str) -> Res<()> {
        self.inner.send_with_id(id, text, delivery_id)
    }

    fn list(&self, labels: &[String]) -> Res<Vec<String>> {
        let listed = self.inner.list()?;
        Ok(listed
            .into_iter()
            .filter(|x| labels.iter().all(|l| x.labels.contains(l)))
            .map(|x| x.id)
            .collect())
    }

    fn archive(&self, id: &str) -> Res<()> {
        self.inner.archive(id)
    }

    fn discard(&self, id: &str) -> Res<()> {
        self.inner.discard(id)
    }

    fn inspect(&self, id: &str) -> Res<Agent> {
        Ok(self.inner.inspect(id)?.state)
    }

    fn inspect_detail(&self, id: &str) -> Res<Inspected> {
        self.inner.inspect(id)
    }

    fn labels(&self, id: &str, labels: &[String]) -> Res<()> {
        self.inner.set_labels(id, labels)
    }

    fn observe(&self, cursor: u64) -> Res<(Vec<Obs>, u64)> {
        self.inner.observe(cursor)
    }

    fn events(&self, cursor: u64) -> Res<(Vec<Obs>, u64)> {
        self.inner.events(cursor)
    }

    fn capabilities(&self) -> Capabilities {
        self.inner.capabilities()
    }

    fn untested_version(&self) -> Option<&str> {
        self.inner.untested_version()
    }

    fn turn_states(&self) -> Res<Vec<(String, Busy)>> {
        self.inner.turn_states()
    }
}

fn cli_cmd_from_env() -> Vec<String> {
    match std::env::var("ROLEKIT_CLI_CMD")
        .ok()
        .filter(|s| !s.trim().is_empty())
    {
        Some(cmd) => vec!["sh".into(), "-c".into(), cmd],
        None => vec!["sleep".into(), "300".into()],
    }
}

/// The settings `spawn command` and `spawn timeout` of the `paseo` adapter, from the environment.
pub fn spawn_settings() -> Res<(Vec<String>, std::time::Duration)> {
    let var = |name: &str| std::env::var(name).ok();
    Ok((
        crate::adapters::paseo::parse_spawn_command(var("ROLEKIT_SPAWN_COMMAND").as_deref())?,
        crate::adapters::paseo::parse_spawn_timeout(var("ROLEKIT_SPAWN_TIMEOUT_SECS").as_deref())?,
    ))
}

/// The adapter named by `ROLEKIT_RUNNER`: `fake` (default), `cli`, or `paseo` (`F-66`).
pub fn from_env(home: &std::path::Path) -> Res<Box<dyn Runner>> {
    match std::env::var(RUNNER_VAR).as_deref() {
        Ok("fake") | Ok("") | Err(_) => Ok(Box::new(Fake::persisted(home)?)),
        Ok("cli") => {
            let cli = crate::adapters::cli::CliAdapter::new_persistent(
                &home.join("cli-runner"),
                cli_cmd_from_env(),
            )?;
            Ok(Box::new(AdapterRunner::new(cli)))
        }
        Ok("paseo") => {
            let bin = std::env::var("ROLEKIT_PASEO_BIN")
                .ok()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "paseo".into());
            let daemon =
                crate::adapters::paseo::ShellDaemon::with_state(&bin, &home.join("paseo-events"))
                    .with_lease_lookup(crate::wiring::lease_lookup(home));
            // A bad setting stops a spawn only: `run` returns it, and `doctor` names it.
            let daemon = match spawn_settings() {
                Ok((command, limit)) => {
                    daemon.with_spawn_command(command).with_spawn_timeout(limit)
                }
                Err(e) => daemon.with_spawn_setting_error(e.msg),
            };
            let adapter = crate::adapters::paseo::PaseoAdapter::with_home(
                daemon,
                BTreeMap::new(),
                home.to_path_buf(),
            )?;
            Ok(Box::new(AdapterRunner::new(adapter)))
        }
        Ok(other) => fail(
            DRIFT,
            format!("{RUNNER_VAR}={other:?}: unknown adapter (valid: fake, cli, paseo)"),
        ),
    }
}

/// What a refusal says when the cleanup of `session` failed: the operator must stop it.
pub fn still_live(session: &str, cleanup: Res<()>) -> Option<String> {
    let e = cleanup.err()?;
    Some(format!("the session {session} is still live: {}", e.msg))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn l(s: &[&str]) -> Vec<String> {
        s.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn spawn_returns_a_session_id_and_the_session_is_live() {
        let f = Fake::in_memory();
        let id = f.spawn(&l(&["role=task-worker"])).unwrap();
        assert!(crate::key::is_agent_id(&id));
        assert_eq!(f.inspect(&id).unwrap(), Agent::Live);
        assert_eq!(f.inspect(&fake_id(99)).unwrap(), Agent::NotFound);
    }

    #[test]
    fn a_running_session_refuses_a_plain_archive_and_takes_a_forced_one() {
        let f = Fake::in_memory();
        let id = f.spawn(&l(&["role=task-worker"])).unwrap();
        f.set_running(&id, true).unwrap();
        assert!(f.archive(&id).is_err());
        assert_eq!(f.inspect(&id).unwrap(), Agent::Live);
        f.discard(&id).unwrap();
        assert_eq!(f.inspect(&id).unwrap(), Agent::Archived);
    }

    #[test]
    fn ids_are_distinct() {
        let f = Fake::in_memory();
        assert_ne!(f.spawn(&[]).unwrap(), f.spawn(&[]).unwrap());
    }

    #[test]
    fn list_filters_by_every_label_and_skips_archived() {
        let f = Fake::in_memory();
        let a = f.spawn(&l(&["role=pm", "area=x"])).unwrap();
        let b = f.spawn(&l(&["role=pm", "area=y"])).unwrap();
        assert_eq!(
            f.list(&l(&["role=pm"])).unwrap(),
            vec![a.clone(), b.clone()]
        );
        assert_eq!(f.list(&l(&["role=pm", "area=y"])).unwrap(), vec![b.clone()]);
        f.archive(&b).unwrap();
        assert_eq!(f.list(&l(&["role=pm"])).unwrap(), vec![a]);
        assert_eq!(f.inspect(&b).unwrap(), Agent::Archived);
        f.archive(&b).unwrap();
    }

    #[test]
    fn send_reaches_a_live_session_only() {
        let f = Fake::in_memory();
        let a = f.spawn(&[]).unwrap();
        f.send(&a, "one").unwrap();
        f.send(&a, "two").unwrap();
        assert_eq!(f.inbox(&a), vec!["one", "two"]);
        f.archive(&a).unwrap();
        assert!(f.send(&a, "late").is_err());
        assert!(f.send(&fake_id(99), "x").is_err());
    }

    #[test]
    fn labels_add_and_replace_by_name() {
        let f = Fake::in_memory();
        let a = f.spawn(&l(&["role=pm"])).unwrap();
        f.labels(&a, &l(&["role=pm-retired", "area=x"])).unwrap();
        assert!(f.list(&l(&["role=pm"])).unwrap().is_empty());
        assert_eq!(
            f.list(&l(&["role=pm-retired", "area=x"])).unwrap(),
            vec![a.clone()]
        );
        f.archive(&a).unwrap();
        assert!(f.labels(&a, &l(&["role=z"])).is_err());
    }

    #[test]
    fn a_persisted_fake_survives_a_new_process() {
        let d = tempfile::tempdir().unwrap();
        let id = Fake::persisted(d.path())
            .unwrap()
            .spawn(&l(&["role=a"]))
            .unwrap();
        let again = Fake::persisted(d.path()).unwrap();
        assert_eq!(again.inspect(&id).unwrap(), Agent::Live);
        assert_eq!(again.spawn(&[]).unwrap(), fake_id(2));
    }
}
