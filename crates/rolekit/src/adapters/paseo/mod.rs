//! The `paseo` adapter: a harness with a daemon. `Daemon` is the wire to it. `Replay` serves a
//! recorded fixture, so tests and drills need no daemon (`ADP-3`). `ShellDaemon` runs the pinned
//! `paseo` CLI. `react` turns each observation into one transition, and `Guarded` refuses a
//! `send` to a `retired` session before it reaches the daemon.
pub mod drill;
pub(crate) mod spawn_command;
pub(crate) use spawn_command::timed;
mod view;
use crate::digest::watch::SessionView;

use super::{Adapter, Capabilities, Inspected, Level, Listed, Obs, SpawnSpec, check_labels};
use crate::error::{DRIFT, ERR, Res, USAGE, fail, refuse_why};
use crate::ledger::wake::Busy;
use crate::runner::Agent;
use rusqlite::{OptionalExtension, params};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Every `paseo` CLI version this adapter accepts by default. A version is listed only with a
/// recorded fixture set under `fixtures/<version>/` (`ADP-1`). Add one with the steps in
/// `docs/adapter-guide.md`.
pub const TESTED_RUNNERS: &[&str] = &["0.18.2", "0.22.2", "0.22.4"];
/// The newest tested version, printed by `doctor`.
pub const PINNED_RUNNER: &str = TESTED_RUNNERS[TESTED_RUNNERS.len() - 1];
/// A permission prompt older than this many seconds becomes one `BLOCKED` row (`PRE-2`).
pub const PROMPT_LIMIT_SECS: u64 = 600;
/// The replay fixture of the first tested version.
pub const FIXTURE: &str = include_str!("fixtures/0.18.2/observations.json");

/// One recorded file of a version: `observations.json`, and for 0.22.x also `version.txt`,
/// `ls.json`, `ls-all.json`, `inspect.json` and `logs.json`. `None` for a version or file with no
/// record.
pub fn fixture(version: &str, name: &str) -> Option<&'static str> {
    Some(match (version, name) {
        ("0.18.2", "observations.json") => FIXTURE,
        ("0.22.2", "observations.json") => include_str!("fixtures/0.22.2/observations.json"),
        ("0.22.2", "version.txt") => include_str!("fixtures/0.22.2/version.txt"),
        ("0.22.2", "ls.json") => include_str!("fixtures/0.22.2/ls.json"),
        ("0.22.2", "ls-all.json") => include_str!("fixtures/0.22.2/ls-all.json"),
        ("0.22.2", "inspect.json") => include_str!("fixtures/0.22.2/inspect.json"),
        ("0.22.2", "logs.json") => include_str!("fixtures/0.22.2/logs.json"),
        ("0.22.4", "observations.json") => include_str!("fixtures/0.22.4/observations.json"),
        ("0.22.4", "version.txt") => include_str!("fixtures/0.22.4/version.txt"),
        ("0.22.4", "ls.json") => include_str!("fixtures/0.22.4/ls.json"),
        ("0.22.4", "ls-all.json") => include_str!("fixtures/0.22.4/ls-all.json"),
        ("0.22.4", "inspect.json") => include_str!("fixtures/0.22.4/inspect.json"),
        ("0.22.4", "logs.json") => include_str!("fixtures/0.22.4/logs.json"),
        _ => return None,
    })
}

fn version_key(v: &str) -> Option<(u64, u64, u64)> {
    let mut parts = v.trim().trim_start_matches('v').split('.');
    let mut next = || parts.next()?.parse::<u64>().ok();
    let key = (next()?, next()?, next()?);
    parts.next().is_none().then_some(key)
}

/// The tested version nearest to `reported`, for the `ADP-1` refusal text. A text that is not a
/// version gives the newest tested one.
pub fn nearest_tested(reported: &str) -> &'static str {
    let flat = |(a, b, c): (u64, u64, u64)| {
        u128::from(a) * 1_000_000 + u128::from(b) * 1_000 + u128::from(c)
    };
    let newest = TESTED_RUNNERS[TESTED_RUNNERS.len() - 1];
    let Some(want) = reported.split_whitespace().find_map(version_key).map(flat) else {
        return newest;
    };
    TESTED_RUNNERS
        .iter()
        .copied()
        .min_by_key(|t| version_key(t).map(flat).unwrap_or(u128::MAX).abs_diff(want))
        .unwrap_or(newest)
}

/// `ShellDaemon::events` diffs snapshots of `paseo ls`. It detects an archive outside `rolekit`
/// (`archive`) and a failed turn (`rotate`), each with a test. Every verb without a detector
/// declares `open` (`ADP-1`, `ADP-5`, F-72). Raise a level only when its detector or hook ships
/// with a test. Order: spawn, send, report, rotate, archive, gate.
pub fn capabilities() -> Capabilities {
    Capabilities::new(
        "paseo",
        PINNED_RUNNER,
        [
            Level::Open,
            Level::Open,
            Level::Open,
            Level::Detected,
            Level::Detected,
            Level::Open,
        ],
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeaseState {
    Vacant,
    Active,
    Rotating,
    Retired,
}

/// The lease of one session, as the adapter needs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeaseRef {
    pub role_key: String,
    pub state: LeaseState,
}

/// What code does about one observation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reaction {
    /// Cold start of a new holder. The old lease becomes `retired`.
    Rotate { role_key: String },
    /// The lease becomes `vacant` and `tick` raises one alarm.
    Vacant { role_key: String, alarm: bool },
    /// One `report` row with state `BLOCKED` to `reply_to_role`, with the exact call.
    Blocked { role_key: String, call: String },
    /// The spawn is refused. Nothing starts.
    SpawnRefused { model: String },
    /// One `stopped-no-report` row.
    StoppedNoReport { role_key: String },
    /// The observation carries nothing to do (a young prompt, or a retired or unknown session).
    Ignore,
}

/// One observation and the lease map decide one reaction. No payload text decides it (`GEN-7`).
/// Only `Active` leases react (`F-109`): `Vacant`, `Rotating` and `Retired` leases are ignored.
pub fn react(obs: &Obs, leases: &BTreeMap<String, LeaseRef>) -> Reaction {
    let lease = |s: &String| leases.get(s).filter(|l| l.state == LeaseState::Active);
    match obs {
        Obs::UnsupportedModel { model } => Reaction::SpawnRefused {
            model: model.clone(),
        },
        Obs::TurnFailure { session } => match lease(session) {
            Some(l) => Reaction::Rotate {
                role_key: l.role_key.clone(),
            },
            None => Reaction::Ignore,
        },
        Obs::ManualArchive { session } => match lease(session) {
            Some(l) => Reaction::Vacant {
                role_key: l.role_key.clone(),
                alarm: true,
            },
            None => Reaction::Ignore,
        },
        Obs::PermissionPrompt {
            session,
            age_secs,
            call,
        } => match lease(session) {
            Some(l) if *age_secs > PROMPT_LIMIT_SECS => Reaction::Blocked {
                role_key: l.role_key.clone(),
                call: call.clone(),
            },
            _ => Reaction::Ignore,
        },
        Obs::ExitNoReport { session } => match lease(session) {
            Some(l) => Reaction::StoppedNoReport {
                role_key: l.role_key.clone(),
            },
            None => Reaction::Ignore,
        },
    }
}

/// The wire to the paseo daemon.
pub trait Daemon {
    fn version(&self) -> Res<String>;
    fn run(&self, spec: &SpawnSpec) -> Res<String>;
    fn message(&self, id: &str, text: &str) -> Res<()>;
    fn agents(&self) -> Res<Vec<Listed>>;
    /// The turn state of each listed session, from one `ls`.
    fn turn_states(&self) -> Res<Vec<(String, Busy)>> {
        Ok(vec![])
    }
    fn inspect(&self, id: &str) -> Res<Inspected>;
    /// What the watch rules read of a session; a daemon that cannot say returns `None`.
    fn view(&self, id: &str) -> Res<Option<SessionView>> {
        let _ = id;
        Ok(None)
    }
    /// Whether `text` reached the session at or after `since`; `None`: this daemon cannot say.
    fn landed(&self, id: &str, text: &str, since: f64) -> Res<Option<bool>> {
        let _ = (id, text, since);
        Ok(None)
    }
    fn archive(&self, id: &str) -> Res<()>;
    /// Archive a session that a failed spawn or rotation just started: it may be running.
    fn discard(&self, id: &str) -> Res<()> {
        self.archive(id)
    }
    fn events(&self, cursor: u64) -> Res<(Vec<Obs>, u64)>;
    /// Add or replace labels on a live session (G-10).
    fn set_labels(&self, id: &str, labels: &[String]) -> Res<()> {
        let _ = (id, labels);
        Ok(())
    }
    /// The turn ends after `cursor`: the session and the text it ended its turn with (DSK-26).
    /// A daemon that reads no turn text returns none.
    /// `holds` says whether a session holds a lease: a daemon that pays for each read skips the rest.
    fn turn_ends(&self, cursor: u64, holds: &dyn Fn(&str) -> bool) -> Res<Vec<TurnEnd>> {
        let _ = (cursor, holds);
        Ok(vec![])
    }
}

/// One session turn end: the session and the text of its last message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnEnd {
    pub session: String,
    pub text: String,
}

/// What the desk check made of one turn end (DSK-26, F-101).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TurnVerdict {
    /// The turn passes: no question to the owner outside the desk.
    Passed,
    /// The turn asks the owner outside the desk; the session got the refusal.
    Refused { role_key: String },
    /// A retired, vacant or unknown session: nothing to check or send.
    Ignored,
}

#[derive(Deserialize)]
struct Fx {
    runner_version: String,
    agents: Vec<FxAgent>,
    events: Vec<FxEvent>,
}

#[derive(Deserialize)]
struct FxAgent {
    id: String,
    role_key: String,
    lease: String,
    labels: Vec<String>,
    #[serde(default)]
    context_size: Option<u64>,
    #[serde(default)]
    turn_healthy: Option<bool>,
    #[serde(default)]
    open_prompt_age_secs: Option<u64>,
}

#[derive(Deserialize)]
struct FxEvent {
    kind: String,
    session: Option<String>,
    age_secs: Option<u64>,
    call: Option<String>,
    model: Option<String>,
    text: Option<String>,
}

/// A recorded run. `sent` counts each `message` call by session, so a test can prove that a
/// retired session got none.
pub struct Replay {
    fx: Fx,
    next: Mutex<u64>,
    sent: Mutex<BTreeMap<String, usize>>,
    archived: Mutex<Vec<String>>,
    label_overrides: Mutex<BTreeMap<String, Vec<String>>>,
}

impl Replay {
    pub fn from_fixture(text: &str) -> Res<Replay> {
        let fx: Fx =
            serde_json::from_str(text).or_else(|e| fail(DRIFT, format!("paseo fixture: {e}")))?;
        Ok(Replay {
            fx,
            next: Mutex::new(100),
            sent: Mutex::new(BTreeMap::new()),
            archived: Mutex::new(vec![]),
            label_overrides: Mutex::new(BTreeMap::new()),
        })
    }

    pub fn recorded() -> Replay {
        Replay::from_fixture(FIXTURE).expect("the shipped fixture parses")
    }

    /// The lease map that the fixture records.
    pub fn leases(&self) -> BTreeMap<String, LeaseRef> {
        self.fx
            .agents
            .iter()
            .map(|a| {
                let state = match a.lease.as_str() {
                    "active" => LeaseState::Active,
                    "rotating" => LeaseState::Rotating,
                    "retired" => LeaseState::Retired,
                    _ => LeaseState::Vacant,
                };
                (
                    sid(&a.id),
                    LeaseRef {
                        role_key: a.role_key.clone(),
                        state,
                    },
                )
            })
            .collect()
    }

    /// Number of `message` calls that reached this session.
    pub fn sends_to(&self, id: &str) -> usize {
        self.sent.lock().unwrap().get(id).copied().unwrap_or(0)
    }
}

/// A fixture token `s<N>` is the synthetic session id number N. Any other text stays as it is.
fn sid(token: &str) -> String {
    match token.strip_prefix('s').and_then(|n| n.parse::<u64>().ok()) {
        Some(n) => crate::runner::fake_id(n),
        None => token.to_string(),
    }
}

fn event(e: &FxEvent) -> Option<Obs> {
    let s = || sid(e.session.as_deref().unwrap_or_default());
    Some(match e.kind.as_str() {
        "turn_failure" => Obs::TurnFailure { session: s() },
        "manual_archive" => Obs::ManualArchive { session: s() },
        "permission_prompt" => Obs::PermissionPrompt {
            session: s(),
            age_secs: e.age_secs.unwrap_or(0),
            call: e.call.clone().unwrap_or_default(),
        },
        "unsupported_model" => Obs::UnsupportedModel {
            model: e.model.clone().unwrap_or_default(),
        },
        "exit_no_report" => Obs::ExitNoReport { session: s() },
        _ => return None,
    })
}

impl Daemon for Replay {
    fn version(&self) -> Res<String> {
        Ok(self.fx.runner_version.clone())
    }

    fn run(&self, spec: &SpawnSpec) -> Res<String> {
        let _ = spec;
        let mut n = self.next.lock().unwrap();
        *n += 1;
        Ok(crate::runner::fake_id(*n))
    }

    fn message(&self, id: &str, _text: &str) -> Res<()> {
        *self.sent.lock().unwrap().entry(id.to_string()).or_insert(0) += 1;
        Ok(())
    }

    fn agents(&self) -> Res<Vec<Listed>> {
        let gone = self.archived.lock().unwrap();
        let overrides = self.label_overrides.lock().unwrap();
        Ok(self
            .fx
            .agents
            .iter()
            .filter(|a| {
                let expanded = sid(&a.id);
                a.lease != "retired" && !gone.contains(&expanded)
            })
            .map(|a| {
                let id = sid(&a.id);
                let labels = merge_labels(&a.labels, overrides.get(&id));
                Listed { id, labels }
            })
            .collect())
    }

    fn inspect(&self, id: &str) -> Res<Inspected> {
        let target = sid(id);
        let gone = self.archived.lock().unwrap();
        let overrides = self.label_overrides.lock().unwrap();
        Ok(match self.fx.agents.iter().find(|a| sid(&a.id) == target) {
            None => Inspected {
                state: Agent::NotFound,
                context_size: 0,
                turn_healthy: false,
                open_prompt_age_secs: None,
                labels: vec![],
            },
            Some(a) => {
                let archived = a.lease == "retired" || gone.contains(&target);
                Inspected {
                    state: if archived {
                        Agent::Archived
                    } else {
                        Agent::Live
                    },
                    context_size: a.context_size.unwrap_or(0),
                    turn_healthy: !archived && a.turn_healthy.unwrap_or(true),
                    open_prompt_age_secs: a.open_prompt_age_secs,
                    labels: merge_labels(&a.labels, overrides.get(&target)),
                }
            }
        })
    }

    fn set_labels(&self, id: &str, labels: &[String]) -> Res<()> {
        let target = sid(id);
        let mut overrides = self.label_overrides.lock().unwrap();
        let entry = overrides.entry(target).or_default();
        for l in labels {
            let name = l.split('=').next().unwrap_or(l);
            entry.retain(|x| x.split('=').next() != Some(name));
            entry.push(l.clone());
        }
        Ok(())
    }

    fn archive(&self, id: &str) -> Res<()> {
        let target = sid(id);
        let mut gone = self.archived.lock().unwrap();
        if !gone.contains(&target) {
            gone.push(target);
        }
        Ok(())
    }

    fn events(&self, cursor: u64) -> Res<(Vec<Obs>, u64)> {
        let from = (cursor as usize).min(self.fx.events.len());
        Ok((
            self.fx.events[from..].iter().filter_map(event).collect(),
            self.fx.events.len() as u64,
        ))
    }

    fn turn_ends(&self, cursor: u64, _holds: &dyn Fn(&str) -> bool) -> Res<Vec<TurnEnd>> {
        let from = (cursor as usize).min(self.fx.events.len());
        Ok(self.fx.events[from..]
            .iter()
            .filter(|e| e.kind == "turn_end")
            .map(|e| TurnEnd {
                session: sid(e.session.as_deref().unwrap_or_default()),
                text: e.text.clone().unwrap_or_default(),
            })
            .collect())
    }
}

/// The tested `paseo` CLI. A version outside `TESTED_RUNNERS` is refused, because the observation
/// shapes are recorded against those versions. This daemon reads no event stream from the CLI: `events` is
/// empty, which is why the levels in [`capabilities`] stay `detected` and `open`.
pub struct ShellDaemon {
    bin: String,
    /// Where the snapshot and the event log live. None: `events` returns nothing.
    state: Option<PathBuf>,
    /// Setting `spawn command`: an argv that starts a session in place of `paseo run`. Empty: unset.
    spawn_command: Vec<String>,
    spawn_timeout: std::time::Duration,
    /// Why the spawn settings could not be read: `run` refuses with it.
    spawn_setting_error: Option<String>,
    /// Does the session or agent id hold a lease? None: there is no store to ask.
    held: Option<LeaseLookup>,
    /// The longest a `paseo send` may run.
    send_timeout: std::time::Duration,
    /// Where `.paseo/agents` and the transcripts are. None: `view` says nothing.
    user_home: Option<PathBuf>,
}

/// The longest a command that only reads for `view` may take.
const VIEW_LIMIT: std::time::Duration = std::time::Duration::from_secs(20);
/// The default time limit of a send: under the 180 s after which the digest takes a send for dead.
pub const SEND_LIMIT: std::time::Duration = std::time::Duration::from_secs(150);

/// Answers whether an id is the holder of a lease.
pub type LeaseLookup = Box<dyn Fn(&str) -> bool + Send + Sync>;

/// Reads the setting `spawn command` from `ROLEKIT_SPAWN_COMMAND`: a JSON array of strings (an
/// argv, so no shell quoting applies). Unset or blank: no setting. Anything else is refused.
pub fn parse_spawn_command(raw: Option<&str>) -> Res<Vec<String>> {
    let Some(raw) = raw.map(str::trim).filter(|r| !r.is_empty()) else {
        return Ok(Vec::new());
    };
    let argv: Vec<String> = serde_json::from_str(raw).or_else(|e| {
        fail(
            USAGE,
            format!("ROLEKIT_SPAWN_COMMAND must be a JSON array of strings: {e}"),
        )
    })?;
    if argv.iter().any(|a| a.is_empty()) {
        return fail(USAGE, "ROLEKIT_SPAWN_COMMAND must not hold an empty string");
    }
    Ok(argv)
}

/// Reads the setting `spawn timeout` from `ROLEKIT_SPAWN_TIMEOUT_SECS`: whole seconds, at least 1.
pub fn parse_spawn_timeout(raw: Option<&str>) -> Res<std::time::Duration> {
    let Some(raw) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(spawn_command::DEFAULT_LIMIT);
    };
    match raw.parse::<u64>() {
        Ok(secs) if secs > 0 => Ok(std::time::Duration::from_secs(secs)),
        _ => fail(
            USAGE,
            format!(
                "ROLEKIT_SPAWN_TIMEOUT_SECS must be a whole number of seconds above 0, got {raw:?}"
            ),
        ),
    }
}

/// What the event source remembers of one live agent between two polls.
#[derive(Debug, Clone, Default, serde::Serialize, Deserialize)]
#[serde(default)]
struct Seen {
    status: String,
    session: String,
    wait_since: Option<i64>,
    prompted: bool,
}

#[derive(Debug, Clone, Default, serde::Serialize, Deserialize)]
#[serde(default)]
struct Snapshot {
    agents: BTreeMap<String, Seen>,
    /// Agents that `rolekit` itself archived: their leaving the list is no event.
    ours: Vec<String>,
    seq: u64,
    started: bool,
}

#[derive(Debug, serde::Serialize, Deserialize)]
struct Logged {
    seq: u64,
    kind: String,
    session: String,
    age_secs: u64,
}

impl ShellDaemon {
    pub fn new(bin: &str) -> ShellDaemon {
        ShellDaemon {
            bin: bin.to_string(),
            state: None,
            spawn_command: Vec::new(),
            spawn_timeout: spawn_command::DEFAULT_LIMIT,
            send_timeout: SEND_LIMIT,
            user_home: std::env::var_os("HOME").map(PathBuf::from),
            spawn_setting_error: None,
            held: None,
        }
    }

    /// Setting `spawn command`: `run` executes this argv in place of `<bin> run`. It receives the
    /// flags of `paseo run` and the prompt as its last argument, prints the agent id on stdout, and
    /// refuses the spawn with a non-zero exit. An empty list leaves the setting unset.
    pub fn with_spawn_command(mut self, argv: Vec<String>) -> ShellDaemon {
        self.spawn_command = argv;
        self
    }

    /// The home of the user whose `paseo` this is.
    pub fn with_user_home(mut self, home: &Path) -> ShellDaemon {
        self.user_home = Some(home.to_path_buf());
        self
    }

    /// The longest a send may run.
    pub fn with_send_timeout(mut self, limit: std::time::Duration) -> ShellDaemon {
        self.send_timeout = limit;
        self
    }

    /// Setting `spawn timeout`: the longest a `spawn command` may run (default 120 s).
    pub fn with_spawn_timeout(mut self, limit: std::time::Duration) -> ShellDaemon {
        self.spawn_timeout = limit;
        self
    }

    /// A bad spawn setting: every `run` refuses with `why`; the other calls work.
    pub fn with_spawn_setting_error(mut self, why: String) -> ShellDaemon {
        self.spawn_setting_error = Some(why);
        self
    }

    /// The lease lookup: the cleanup of a failed spawn never archives a lease holder.
    pub fn with_lease_lookup(mut self, held: LeaseLookup) -> ShellDaemon {
        self.held = Some(held);
        self
    }

    /// Like `new`, with a state directory for the event source (`events`).
    pub fn with_state(bin: &str, dir: &Path) -> ShellDaemon {
        ShellDaemon {
            bin: bin.to_string(),
            state: Some(dir.to_path_buf()),
            spawn_command: Vec::new(),
            spawn_timeout: spawn_command::DEFAULT_LIMIT,
            send_timeout: SEND_LIMIT,
            user_home: std::env::var_os("HOME").map(PathBuf::from),
            spawn_setting_error: None,
            held: None,
        }
    }

    fn load_snapshot(dir: &Path) -> Res<Snapshot> {
        match std::fs::read_to_string(dir.join("snapshot.json")) {
            Ok(t) => serde_json::from_str(&t).or_else(|e| {
                fail(
                    DRIFT,
                    format!("{}: {e}", dir.join("snapshot.json").display()),
                )
            }),
            Err(_) => Ok(Snapshot::default()),
        }
    }

    /// Read `paseo ls -g --json` once and diff it against the stored snapshot at time `now`
    /// (seconds). Each change appends rows to `events.jsonl`. The first poll is a baseline and
    /// appends nothing.
    pub fn poll(&self, now: i64) -> Res<()> {
        let Some(dir) = &self.state else {
            return Ok(());
        };
        std::fs::create_dir_all(dir).or_else(|e| fail(ERR, format!("{}: {e}", dir.display())))?;
        let text = self.sh(&["ls", "-g", "--json"])?;
        let v: serde_json::Value =
            serde_json::from_str(&text).or_else(|e| fail(DRIFT, format!("paseo ls: {e}")))?;
        let mut snap = Self::load_snapshot(dir)?;
        let prompts = self.pending_prompts();
        let mut cur: BTreeMap<String, Seen> = BTreeMap::new();
        for r in v.as_array().cloned().unwrap_or_default() {
            let Some(id) = r.get("id").and_then(|i| i.as_str()) else {
                continue;
            };
            let session = session_of(&parse_labels(r.get("labels"))).unwrap_or_else(|| id.into());
            let status = r
                .get("status")
                .and_then(|s| s.as_str())
                .unwrap_or("")
                .to_string();
            let old = snap.agents.get(id);
            // With no permission list, what the last poll knew stays.
            let waiting = match &prompts {
                Some(p) => p.contains(id),
                None => old.is_some_and(|o| o.wait_since.is_some()),
            };
            let wait_since = if waiting {
                Some(old.and_then(|o| o.wait_since).unwrap_or(now))
            } else {
                None
            };
            let prompted = waiting && old.is_some_and(|o| o.prompted);
            cur.insert(
                id.to_string(),
                Seen {
                    status,
                    session,
                    wait_since,
                    prompted,
                },
            );
        }
        let mut rows: Vec<(&str, String, u64)> = Vec::new();
        if snap.started {
            for (id, old) in &snap.agents {
                match cur.get(id) {
                    None if !snap.ours.contains(id) => {
                        rows.push(("manual_archive", old.session.clone(), 0));
                    }
                    None => {}
                    Some(new) => {
                        if new.status == "error" && old.status != "error" {
                            rows.push(("turn_failure", new.session.clone(), 0));
                        } else if old.status == "running"
                            && matches!(new.status.as_str(), "idle" | "closed")
                        {
                            rows.push(("exit_no_report", new.session.clone(), 0));
                        }
                    }
                }
            }
            for new in cur.values_mut() {
                if let (Some(since), false) = (new.wait_since, new.prompted) {
                    let age = (now - since).max(0) as u64;
                    if age > PROMPT_LIMIT_SECS {
                        new.prompted = true;
                        rows.push(("permission_prompt", new.session.clone(), age));
                    }
                }
            }
        }
        snap.ours.retain(|id| cur.contains_key(id));
        snap.agents = cur;
        snap.started = true;
        if !rows.is_empty() {
            use std::io::Write;
            let mut f = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(dir.join("events.jsonl"))
                .or_else(|e| fail(ERR, format!("events.jsonl: {e}")))?;
            for (kind, session, age_secs) in rows {
                snap.seq += 1;
                let row = Logged {
                    seq: snap.seq,
                    kind: kind.into(),
                    session,
                    age_secs,
                };
                writeln!(f, "{}", serde_json::to_string(&row).unwrap_or_default())
                    .or_else(|e| fail(ERR, format!("events.jsonl: {e}")))?;
            }
        }
        let tmp = dir.join("snapshot.json.tmp");
        std::fs::write(&tmp, serde_json::to_string(&snap).unwrap_or_default())
            .and_then(|_| std::fs::rename(&tmp, dir.join("snapshot.json")))
            .or_else(|e| fail(ERR, format!("snapshot.json: {e}")))
    }

    /// The logged events after `cursor` and the next cursor. It runs no poll.
    pub fn read_events(&self, cursor: u64) -> Res<(Vec<Obs>, u64)> {
        let Some(dir) = &self.state else {
            return Ok((vec![], cursor));
        };
        let text = std::fs::read_to_string(dir.join("events.jsonl")).unwrap_or_default();
        let mut next = cursor;
        let mut out = Vec::new();
        for row in text
            .lines()
            .filter_map(|l| serde_json::from_str::<Logged>(l).ok())
            .filter(|r| r.seq > cursor)
        {
            next = next.max(row.seq);
            let session = row.session;
            out.push(match row.kind.as_str() {
                "manual_archive" => Obs::ManualArchive { session },
                "turn_failure" => Obs::TurnFailure { session },
                "exit_no_report" => Obs::ExitNoReport { session },
                "permission_prompt" => Obs::PermissionPrompt {
                    session,
                    age_secs: row.age_secs,
                    call: String::new(),
                },
                _ => continue,
            });
        }
        Ok((out, next))
    }

    fn mark_ours(&self, agent: &str) -> Res<()> {
        let Some(dir) = &self.state else {
            return Ok(());
        };
        std::fs::create_dir_all(dir).or_else(|e| fail(ERR, format!("{}: {e}", dir.display())))?;
        let mut snap = Self::load_snapshot(dir)?;
        if !snap.ours.iter().any(|a| a == agent) {
            snap.ours.push(agent.to_string());
        }
        std::fs::write(
            dir.join("snapshot.json"),
            serde_json::to_string(&snap).unwrap_or_default(),
        )
        .or_else(|e| fail(ERR, format!("snapshot.json: {e}")))
    }

    /// The paseo agent id of a rolekit session: the agent that carries its `rolekit_session`
    /// label, including archived agents (`-a`, G-11). An id with no such agent goes to paseo as
    /// it is.
    fn agent_id(&self, session: &str) -> Res<String> {
        Ok(self
            .find_agent(session)?
            .unwrap_or_else(|| session.to_string()))
    }

    /// The agents with a permission prompt open. An `ls` row does not say it. None: the list could
    /// not be read.
    fn pending_prompts(&self) -> Option<BTreeSet<String>> {
        let text = self.sh(&["permit", "ls", "--json"]).ok()?;
        let v: serde_json::Value = serde_json::from_str(&text).ok()?;
        v.as_array()?
            .iter()
            .map(|r| r.get("agentId")?.as_str().map(String::from))
            .collect()
    }

    /// The agent that carries the `rolekit_session` label of `session`, if any.
    fn find_agent(&self, session: &str) -> Res<Option<String>> {
        let want = format!("{SESSION_LABEL}={session}");
        let text = self.sh(&["ls", "-g", "-a", "--json"])?;
        let v: serde_json::Value =
            serde_json::from_str(&text).or_else(|e| fail(DRIFT, format!("paseo ls: {e}")))?;
        let found = v.as_array().and_then(|rows| {
            rows.iter().find_map(|r| {
                let labels = parse_labels(r.get("labels"));
                labels
                    .contains(&want)
                    .then(|| r.get("id").and_then(|i| i.as_str()).map(String::from))
                    .flatten()
            })
        });
        Ok(found)
    }

    fn archive_agent(&self, agent: &str) -> Res<()> {
        self.mark_ours(agent)?;
        match self.sh(&["archive", agent]) {
            Ok(_) => Ok(()),
            Err(e) if e.msg.to_lowercase().contains("already archived") => Ok(()),
            Err(e) => Err(e),
        }
    }

    /// `archive --force`: paseo refuses to archive a running agent without it.
    fn discard_agent(&self, agent: &str) -> Res<()> {
        self.mark_ours(agent)?;
        match self.sh(&["archive", "--force", agent]) {
            Ok(_) => Ok(()),
            Err(e) if e.msg.to_lowercase().contains("already archived") => Ok(()),
            Err(e) => Err(e),
        }
    }

    /// The `ls -g -a` rows: every agent, also the archived and the background ones.
    fn all_agents(&self) -> Res<Vec<serde_json::Value>> {
        let text = self.sh(&["ls", "-g", "-a", "--json"])?;
        let v: serde_json::Value =
            serde_json::from_str(&text).or_else(|e| fail(DRIFT, format!("paseo ls: {e}")))?;
        Ok(v.as_array().cloned().unwrap_or_default())
    }

    /// May the cleanup archive the id that the wrapper printed? Only the full id of an agent that
    /// was not there before the wrapper ran, carries no session label of another spawn and holds
    /// no lease. `before` is None when the first list failed: then nothing is known to be new.
    fn is_new_agent(&self, before: Option<&BTreeSet<String>>, printed: &str) -> bool {
        let Some(before) = before else {
            return false;
        };
        let Ok(rows) = self.all_agents() else {
            return false;
        };
        let listed = rows.iter().any(|r| {
            r.get("id").and_then(|i| i.as_str()) == Some(printed)
                && session_of(&parse_labels(r.get("labels"))).is_none()
        });
        listed && !before.contains(printed) && !self.held.as_ref().is_some_and(|held| held(printed))
    }

    /// Runs the `spawn command` and confirms its agent by the `rolekit_session` label: later calls
    /// find a session by that label only. A spawn that fails leaves no agent live; the cleanup is
    /// best effort and never replaces the reason of the refusal.
    fn run_wrapped(&self, prog: &str, lead: &[String], flags: &[String], session: &str) -> Res<()> {
        let before: Option<BTreeSet<String>> = self.all_agents().ok().map(|rows| {
            rows.iter()
                .filter_map(|r| r.get("id")?.as_str().map(String::from))
                .collect()
        });
        let printed = match spawn_command::run(prog, lead, flags, self.spawn_timeout) {
            Ok(printed) => printed,
            Err(mut e) => {
                if let Ok(Some(agent)) = self.find_agent(session)
                    && let Err(x) = self.discard_agent(&agent)
                {
                    e.msg = format!("{}; the agent {agent} is still live: {}", e.msg, x.msg);
                }
                return Err(e);
            }
        };
        let failed = match self.find_agent(session) {
            Ok(Some(_)) => return Ok(()),
            Ok(None) => fail(
                DRIFT,
                format!(
                    "spawn command {prog}: no agent carries {SESSION_LABEL}={session}; \
                     the wrapper did not forward --label"
                ),
            ),
            Err(e) => Err(e),
        };
        failed.map_err(|mut e| {
            let left = if !self.is_new_agent(before.as_ref(), &printed) {
                Some(format!(
                    "the printed id {printed:?} was not archived: it is not a new agent of this \
                     spawn; check it and stop it by hand"
                ))
            } else {
                self.discard_agent(&printed)
                    .err()
                    .map(|x| format!("the agent {printed} is still live: {}", x.msg))
            };
            if let Some(left) = left {
                e.msg = format!("{}; {left}", e.msg);
            }
            e
        })
    }

    /// Live paseo agents as `(rolekit_session_or_agent_id, paseo_agent_id)`.
    fn live_agent_ids(&self) -> Res<Vec<(String, String)>> {
        let text = self.sh(&["ls", "-g", "--json"])?;
        let v: serde_json::Value =
            serde_json::from_str(&text).or_else(|e| fail(DRIFT, format!("paseo ls: {e}")))?;
        let rows = v.as_array().cloned().unwrap_or_default();
        Ok(rows
            .iter()
            .filter_map(|r| {
                let agent = r.get("id")?.as_str()?.to_string();
                let labels = parse_labels(r.get("labels"));
                let session = session_of(&labels).unwrap_or_else(|| agent.clone());
                Some((session, agent))
            })
            .collect())
    }

    fn sh(&self, args: &[&str]) -> Res<String> {
        let out = std::process::Command::new(&self.bin)
            .args(args)
            .output()
            .or_else(|e| {
                fail(
                    ERR,
                    format!(
                        "{}: {e} (use ROLEKIT_RUNNER=fake or cli when paseo is not installed)",
                        self.bin
                    ),
                )
            })?;
        if !out.status.success() {
            return fail(
                ERR,
                format!(
                    "{} {}: {}",
                    self.bin,
                    args.join(" "),
                    String::from_utf8_lossy(&out.stderr).trim()
                ),
            );
        }
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    }
}

/// The label that ties a paseo agent to its rolekit session id.
const SESSION_LABEL: &str = "rolekit_session";

fn session_of(labels: &[String]) -> Option<String> {
    labels
        .iter()
        .find_map(|l| l.strip_prefix(&format!("{SESSION_LABEL}=")))
        .map(String::from)
}

/// The turn state of one `ls` row. An open permission prompt keeps the turn open, also when the
/// status is already `idle` (a plan approval). `waitingOn` counts background work and awaited
/// agents after the turn ended: it never makes a holder busy, and an idle holder with a count
/// above 0 is `Waiting`. A turn that ended in `error` is `Errored`. An unknown status says nothing.
fn turn_state(row: &serde_json::Value, prompts: &BTreeSet<String>) -> Option<(String, Busy)> {
    let id = row.get("id")?.as_str()?;
    let state = match row.get("status")?.as_str()? {
        "closed" => Busy::Closed,
        _ if prompts.contains(id) => Busy::Tool,
        "running" => Busy::Running,
        "idle" if row.get("waitingOn").and_then(|n| n.as_u64()).unwrap_or(0) > 0 => Busy::Waiting,
        "idle" => Busy::Idle,
        "error" => Busy::Errored,
        _ => return None,
    };
    let session = session_of(&parse_labels(row.get("labels"))).unwrap_or_else(|| id.into());
    Some((session, state))
}

fn parse_labels(val: Option<&serde_json::Value>) -> Vec<String> {
    match val {
        Some(serde_json::Value::Object(m)) => m
            .iter()
            .map(|(k, v)| format!("{k}={}", v.as_str().unwrap_or("")))
            .collect(),
        Some(serde_json::Value::Array(arr)) => arr
            .iter()
            .filter_map(|v| v.as_str().map(String::from))
            .collect(),
        _ => vec![],
    }
}

impl Daemon for ShellDaemon {
    fn version(&self) -> Res<String> {
        self.sh(&["--version"])
    }

    fn run(&self, spec: &SpawnSpec) -> Res<String> {
        if let Some(why) = &self.spawn_setting_error {
            return fail(USAGE, why.clone());
        }
        let mut owned: Vec<String> = vec!["run".into(), "--no-wait".into(), "-q".into()];
        if !spec.provider.is_empty() {
            owned.push("--provider".into());
            owned.push(spec.provider.clone());
        }
        if !spec.model.is_empty() {
            owned.push("--model".into());
            owned.push(spec.model.clone());
        }
        // The preset is a rolekit name, not a provider mode: it never goes to `--mode`. A caller
        // that needs a provider mode passes `options.mode`.
        let session_env = spec
            .options
            .get("rolekit_session")
            .filter(|s| !s.is_empty())
            .cloned()
            .unwrap_or_else(super::cli::random_session_id);
        owned.push("--env".into());
        owned.push(format!("ROLEKIT_SESSION={session_env}"));
        // The session id is the one in the child env. The paseo agent id is found by this label.
        owned.push("--label".into());
        owned.push(format!("{SESSION_LABEL}={session_env}"));
        for (k, v) in &spec.options {
            if k == "rolekit_session" {
                continue;
            }
            owned.push(format!("--{k}"));
            owned.push(v.clone());
        }
        for l in &spec.labels {
            owned.push("--label".into());
            owned.push(l.clone());
        }
        let prompt = if spec.prompt_path.is_empty() {
            if spec.role.is_empty() {
                "ready".to_string()
            } else {
                spec.role.clone()
            }
        } else {
            std::fs::read_to_string(&spec.prompt_path)
                .or_else(|e| fail(ERR, format!("{}: {e}", spec.prompt_path)))?
        };
        owned.push(prompt);
        if let Some((prog, lead)) = self.spawn_command.split_first() {
            // Setting `spawn command`: the flags of `paseo run` without the `run` word.
            self.run_wrapped(prog, lead, &owned[1..], &session_env)?;
        } else {
            let refs: Vec<&str> = owned.iter().map(String::as_str).collect();
            if self.sh(&refs)?.trim().is_empty() {
                return fail(DRIFT, "paseo run printed no agent id");
            }
        }
        Ok(session_env)
    }

    fn view(&self, id: &str) -> Res<Option<SessionView>> {
        let Some(home) = &self.user_home else {
            return Ok(None);
        };
        let ask = |args: &[&str]| match spawn_command::timed(&self.bin, args, VIEW_LIMIT) {
            Ok(Some((status, out, _))) if status.success() => {
                Some(String::from_utf8_lossy(&out).into_owned())
            }
            _ => None,
        };
        let Some(rows) = ask(&["ls", "-g", "-a", "--json"])
            .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        else {
            return fail(ERR, format!("{} ls: no answer", self.bin));
        };
        let want = format!("{SESSION_LABEL}={id}");
        let text = |r: &serde_json::Value| r.get("id").and_then(|i| i.as_str()).map(String::from);
        let row = rows.as_array().and_then(|rows| {
            rows.iter()
                .find(|r| parse_labels(r.get("labels")).contains(&want))
                .or_else(|| rows.iter().find(|r| text(r).as_deref() == Some(id)))
        });
        let agent = row.and_then(text).unwrap_or_else(|| id.to_string());
        let permits = ask(&["permit", "ls", "--json"]);
        // An `ls` row counts the background work; a row that says nothing has none.
        let background = row
            .and_then(|r| r.pointer("/backgroundWork/count")?.as_u64())
            .unwrap_or(0);
        Ok(view::view(home, &agent, permits.as_deref(), background))
    }

    fn landed(&self, id: &str, text: &str, since: f64) -> Res<Option<bool>> {
        let Some(home) = &self.user_home else {
            return Ok(None);
        };
        Ok(view::landed(home, &self.agent_id(id)?, text, since))
    }

    fn message(&self, id: &str, text: &str) -> Res<()> {
        let agent = self.agent_id(id)?;
        // `queue` waits for a running turn to end. The default for a person is `interrupt`, which
        // breaks the turn.
        let args = ["send", "--no-wait", "--behavior", "queue", &agent, text];
        let ran = spawn_command::timed(&self.bin, &args, self.send_timeout)
            .or_else(|e| fail(ERR, format!("{}: {e}", self.bin)))?;
        // Neither error carries the text of the message: it goes to logs and alarms.
        match ran {
            None => fail(
                ERR,
                format!("{} send: {}", self.bin, crate::runner::TIMED_OUT),
            ),
            Some((status, _, err)) if !status.success() => fail(
                ERR,
                format!(
                    "{} send: {}",
                    self.bin,
                    String::from_utf8_lossy(&err).trim()
                ),
            ),
            Some(_) => Ok(()),
        }
    }

    fn agents(&self) -> Res<Vec<Listed>> {
        let text = self.sh(&["ls", "-g", "--json"])?;
        let v: serde_json::Value =
            serde_json::from_str(&text).or_else(|e| fail(DRIFT, format!("paseo ls: {e}")))?;
        let rows = v.as_array().cloned().unwrap_or_default();
        Ok(rows
            .iter()
            .filter_map(|r| {
                let agent = r.get("id")?.as_str()?.to_string();
                let labels = parse_labels(r.get("labels"));
                let id = session_of(&labels).unwrap_or(agent);
                Some(Listed { id, labels })
            })
            .collect())
    }

    fn turn_states(&self) -> Res<Vec<(String, Busy)>> {
        // `-a` also lists background agents. It lists archived ones too: they hold no turn.
        let mut rows = self.all_agents()?;
        rows.retain(|r| r.get("archivedAt").is_none_or(|a| a.is_null()));
        let prompts = self.pending_prompts().unwrap_or_default();
        Ok(rows
            .iter()
            .filter_map(|r| turn_state(r, &prompts))
            .collect())
    }

    fn inspect(&self, id: &str) -> Res<Inspected> {
        let agent = self.agent_id(id)?;
        let text = match self.sh(&["inspect", "--json", &agent]) {
            Ok(t) => t,
            Err(e) if e.msg.to_lowercase().contains("not found") => {
                return Ok(Inspected {
                    state: Agent::NotFound,
                    context_size: 0,
                    turn_healthy: false,
                    open_prompt_age_secs: None,
                    labels: vec![],
                });
            }
            Err(e) => return Err(e),
        };
        let v: serde_json::Value =
            serde_json::from_str(&text).or_else(|e| fail(DRIFT, format!("paseo inspect: {e}")))?;
        // `paseo inspect --json` prints PascalCase keys (0.22.x). The lowercase keys stay for the
        // older shape.
        let key = |a: &str, b: &str| v.get(a).or_else(|| v.get(b));
        let status_str = key("Status", "status")
            .or_else(|| v.get("state"))
            .and_then(|s| s.as_str())
            .unwrap_or("live")
            .to_lowercase();
        let archived_flag = key("Archived", "archived")
            .and_then(|b| b.as_bool())
            .unwrap_or(false)
            || key("ArchivedAt", "archivedAt").is_some_and(|t| !t.is_null());
        let state = match status_str.as_str() {
            _ if archived_flag => Agent::Archived,
            "archived" | "deleted" => Agent::Archived,
            "not_found" | "notfound" => Agent::NotFound,
            _ => Agent::Live,
        };
        let context_size = v
            .get("context_size")
            .or_else(|| v.get("contextSize"))
            .and_then(|n| n.as_u64())
            .or_else(|| v.pointer("/usage/contextTokens").and_then(|n| n.as_u64()))
            .or_else(|| v.pointer("/context/used").and_then(|n| n.as_u64()))
            .unwrap_or(0);
        let turn_healthy = v
            .get("turn_healthy")
            .or_else(|| v.get("turnHealthy"))
            .and_then(|b| b.as_bool())
            .unwrap_or_else(|| {
                state == Agent::Live
                    && status_str != "error"
                    && status_str != "failed"
                    && v.get("lastError").is_none_or(|e| e.is_null())
            });
        let open_prompt_age_secs = v
            .get("open_prompt_age_secs")
            .or_else(|| v.get("openPromptAgeSecs"))
            .and_then(|n| n.as_u64())
            .or_else(|| {
                v.pointer("/pendingPermission/ageSecs")
                    .and_then(|n| n.as_u64())
            });
        let labels = parse_labels(v.get("labels"));
        Ok(Inspected {
            state,
            context_size,
            turn_healthy,
            open_prompt_age_secs,
            labels,
        })
    }

    fn archive(&self, id: &str) -> Res<()> {
        let agent = self.agent_id(id)?;
        self.archive_agent(&agent)
    }

    fn discard(&self, id: &str) -> Res<()> {
        let agent = self.agent_id(id)?;
        self.discard_agent(&agent)
    }

    fn set_labels(&self, id: &str, labels: &[String]) -> Res<()> {
        if labels.is_empty() {
            return Ok(());
        }
        let agent = self.agent_id(id)?;
        let mut owned: Vec<String> = vec!["agent".into(), "update".into(), agent];
        for l in labels {
            owned.push("--label".into());
            owned.push(l.clone());
        }
        let refs: Vec<&str> = owned.iter().map(String::as_str).collect();
        self.sh(&refs).map(|_| ())
    }

    fn events(&self, cursor: u64) -> Res<(Vec<Obs>, u64)> {
        if self.state.is_some() {
            self.poll(crate::clock::now_secs()?)?;
        }
        self.read_events(cursor)
    }

    /// F-101 (DSK-26): read the latest assistant text entry of each live agent via `paseo logs`.
    fn turn_ends(&self, _cursor: u64, holds: &dyn Fn(&str) -> bool) -> Res<Vec<TurnEnd>> {
        let mut out = Vec::new();
        for (session, agent) in self.live_agent_ids()? {
            if !holds(&session) {
                continue;
            }
            let Ok(raw) = self.sh(&["logs", "--filter", "text", "--tail", "1", "--json", &agent])
            else {
                continue;
            };
            if let Some(text) = extract_last_assistant_text(&raw) {
                out.push(TurnEnd { session, text });
            }
        }
        Ok(out)
    }
}

fn merge_labels(base: &[String], overrides: Option<&Vec<String>>) -> Vec<String> {
    let mut merged = base.to_vec();
    if let Some(extra) = overrides {
        for l in extra {
            let name = l.split('=').next().unwrap_or(l);
            merged.retain(|x| x.split('=').next() != Some(name));
            merged.push(l.clone());
        }
    }
    merged
}

fn entry_assistant_text(v: &serde_json::Value) -> Option<String> {
    let obj = v.as_object()?;
    if let Some(role) = obj.get("role").and_then(|r| r.as_str())
        && matches!(role.to_lowercase().as_str(), "user" | "system")
    {
        return None;
    }
    let text = obj
        .get("text")
        .or_else(|| obj.get("content"))
        .or_else(|| obj.get("message"))
        .or_else(|| obj.get("data").and_then(|d| d.get("text")))
        .or_else(|| obj.get("data").and_then(|d| d.get("content")))
        .and_then(|t| t.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    Some(text.to_string())
}

fn extract_last_assistant_text(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(trimmed) {
        if let Some(arr) = v.as_array() {
            return arr.iter().rev().find_map(entry_assistant_text);
        }
        if let Some(items) = v.get("items").and_then(|x| x.as_array()) {
            return items
                .iter()
                .rev()
                .filter(|item| {
                    item.get("type").and_then(|t| t.as_str()) == Some("assistant_message")
                })
                .find_map(entry_assistant_text);
        }
        for key in ["entries", "events", "logs", "messages"] {
            if let Some(arr) = v.get(key).and_then(|x| x.as_array()) {
                return arr.iter().rev().find_map(entry_assistant_text);
            }
        }
        return entry_assistant_text(&v);
    }
    trimmed
        .lines()
        .rev()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .find_map(|v| entry_assistant_text(&v))
}

fn version_matches(reported: &str) -> bool {
    reported
        .split_whitespace()
        .any(|tok| TESTED_RUNNERS.contains(&tok.trim_start_matches('v')))
}

/// One marker file for each (session, delivery id) sent, under `<home>/paseo-delivered/`.
fn delivered_marker(home: &Path, session: &str, delivery_id: &str) -> PathBuf {
    let clean: String = delivery_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    home.join("paseo-delivered")
        .join(format!("{clean}__{session}"))
}

fn is_retired_in_store(home: &Path, session_id: &str) -> Res<bool> {
    // G-11 (ADP-3): never fail open on a store error. If leases cannot be opened or queried,
    // refuse the send so a retired session never receives a message.
    let conn = match crate::db::open(home) {
        Ok(c) => c,
        Err(e) => {
            return refuse_why(
                "ADP-3",
                format!("cannot open lease store to verify retired state ({e})"),
                "rolekit doctor",
            );
        }
    };
    let state: Option<String> = match conn
        .query_row(
            "SELECT state FROM leases WHERE holder_session_id = ?1 ORDER BY generation DESC LIMIT 1",
            [session_id],
            |r| r.get(0),
        )
        .optional()
    {
        Ok(s) => s,
        Err(e) => {
            return refuse_why(
                "ADP-3",
                format!("cannot read lease store to verify retired state ({e})"),
                "rolekit doctor",
            );
        }
    };
    Ok(state.as_deref() == Some("retired"))
}

fn active_lease_in_store(home: &Path, session_id: &str) -> Res<Option<(String, String)>> {
    let db_path = home.join(crate::db::DB_FILE);
    if !db_path.exists() {
        return Ok(None);
    }
    let conn = crate::db::open(home)?;
    let row: Option<(String, String)> = conn
        .query_row(
            "SELECT role_key, scope FROM leases WHERE holder_session_id = ?1 AND state = 'active' ORDER BY generation DESC LIMIT 1",
            [session_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .or_else(|e| fail(ERR, format!("leases: {e}")))?;
    Ok(row)
}

fn turn_marker(home: &Path, session: &str, text: &str) -> PathBuf {
    let mut h = Sha256::new();
    h.update(text.as_bytes());
    let digest = h
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    home.join("paseo-turns")
        .join(format!("{session}__{digest}"))
}

fn record_turn_refusal(home: &Path, scope: &str, role_key: &str) -> Res<()> {
    let conn = crate::db::open(home)?;
    let now = crate::clock::now()?;
    let detail = serde_json::json!({"requirement": "DSK-26", "role": role_key}).to_string();
    conn.execute(
        "INSERT INTO events (scope, kind, subject, detail_json, created_at) VALUES (?1, 'refused', 'desk_check_turn', ?2, ?3)",
        params![scope, detail, now],
    )
    .or_else(|e| fail(ERR, format!("events: {e}")))?;
    Ok(())
}

/// The adapter over a daemon. It checks the pinned version before the first call.
pub struct PaseoAdapter<D: Daemon> {
    daemon: D,
    leases: Mutex<BTreeMap<String, LeaseRef>>,
    home: Option<PathBuf>,
    untested_version: Option<String>,
    delivered_ids: Mutex<BTreeMap<String, Vec<String>>>,
}

impl<D: Daemon> PaseoAdapter<D> {
    /// Refuses a daemon that is not at one of `TESTED_RUNNERS` (exact version token match, F-76).
    pub fn new(daemon: D, leases: BTreeMap<String, LeaseRef>) -> Res<PaseoAdapter<D>> {
        Self::build(daemon, leases, None)
    }

    /// Backed by a `rolekit` home directory for the retired-session guard and the roster's
    /// explicit version opt-in.
    pub fn with_home(
        daemon: D,
        leases: BTreeMap<String, LeaseRef>,
        home: PathBuf,
    ) -> Res<PaseoAdapter<D>> {
        Self::build(daemon, leases, Some(home))
    }

    fn build(
        daemon: D,
        leases: BTreeMap<String, LeaseRef>,
        home: Option<PathBuf>,
    ) -> Res<PaseoAdapter<D>> {
        let v = daemon.version()?;
        let untested_version = if version_matches(&v) {
            None
        } else {
            let allowed = home
                .as_deref()
                .map(crate::state::Roster::load)
                .transpose()?
                .and_then(|roster| roster.allow_untested_paseo_version)
                .filter(|expected| {
                    version_key(expected).is_some()
                        && v.split_whitespace()
                            .any(|token| token.trim_start_matches('v') == expected)
                });
            let Some(version) = allowed else {
                return refuse_why(
                    "ADP-1",
                    format!(
                        "paseo {} found, tested versions are {}; nearest tested version {}",
                        v.trim(),
                        TESTED_RUNNERS.join(", "),
                        nearest_tested(&v)
                    ),
                    "use a tested version or set allow_untested_paseo_version in roster.json",
                );
            };
            Some(version)
        };
        Ok(PaseoAdapter {
            daemon,
            leases: Mutex::new(leases),
            home,
            untested_version,
            delivered_ids: Mutex::new(BTreeMap::new()),
        })
    }

    pub fn daemon(&self) -> &D {
        &self.daemon
    }

    /// Record the lease state of a session. Code calls this on each lease change.
    pub fn set_lease(&self, id: &str, lease: LeaseRef) {
        self.leases.lock().unwrap().insert(id.to_string(), lease);
    }

    /// Each observation after `cursor`, with its reaction, and the next cursor.
    pub fn observe_reacting(&self, cursor: u64) -> Res<(Vec<(Obs, Reaction)>, u64)> {
        let (obs, next) = self.daemon.events(cursor)?;
        let leases = self.leases.lock().unwrap();
        Ok((
            obs.into_iter()
                .map(|o| {
                    let r = react(&o, &leases);
                    (o, r)
                })
                .collect(),
            next,
        ))
    }

    /// F-101 (DSK-26): each session turn end after `cursor` goes through the desk check, the one
    /// `rolekit desk check-turn` runs. A text that asks the owner outside the desk is refused: the
    /// session gets the refusal text and no other answer, and (when backed by a home) one
    /// `refused` row is recorded in `events`. A URL with a `?` passes.
    pub fn check_turn_ends(&self, cursor: u64) -> Res<Vec<(TurnEnd, TurnVerdict)>> {
        let mut out = Vec::new();
        // A lookup that fails reads the session: the check below then reports the store error.
        let holds = |session: &str| {
            let in_memory = self
                .leases
                .lock()
                .unwrap()
                .get(session)
                .is_some_and(|l| l.state == LeaseState::Active);
            in_memory
                || self
                    .home
                    .as_ref()
                    .is_some_and(|h| !matches!(active_lease_in_store(h, session), Ok(None)))
        };
        for turn in self.daemon.turn_ends(cursor, &holds)? {
            let marker = self
                .home
                .as_ref()
                .map(|h| turn_marker(h, &turn.session, &turn.text));
            if marker.as_ref().is_some_and(|m| m.exists()) {
                continue;
            }
            let lease_info = self
                .leases
                .lock()
                .unwrap()
                .get(&turn.session)
                .filter(|l| l.state == LeaseState::Active)
                .map(|l| (l.role_key.clone(), "default".to_string()));
            let lease_info = match lease_info {
                Some(info) => Some(info),
                None => match &self.home {
                    Some(h) => active_lease_in_store(h, &turn.session)?,
                    None => None,
                },
            };
            let verdict = match lease_info {
                None => TurnVerdict::Ignored,
                Some((role_key, scope)) => {
                    match crate::desk_executor::exec_cli::check_turn_text(&turn.text) {
                        Ok(()) => TurnVerdict::Passed,
                        Err(refusal) => {
                            self.send(&turn.session, &refusal.msg)?;
                            if let Some(h) = &self.home {
                                record_turn_refusal(h, &scope, &role_key)?;
                            }
                            TurnVerdict::Refused { role_key }
                        }
                    }
                }
            };
            if let Some(m) = marker
                && verdict != TurnVerdict::Ignored
            {
                if let Some(dir) = m.parent() {
                    let _ = std::fs::create_dir_all(dir);
                }
                std::fs::write(&m, b"")
                    .or_else(|e| fail(DRIFT, format!("{}: {e}", m.display())))?;
            }
            out.push((turn, verdict));
        }
        Ok(out)
    }
}

impl<D: Daemon> Adapter for PaseoAdapter<D> {
    fn untested_version(&self) -> Option<&str> {
        self.untested_version.as_deref()
    }

    fn capabilities(&self) -> Capabilities {
        capabilities()
    }

    fn spawn(&self, spec: &SpawnSpec) -> Res<String> {
        check_labels(spec)?;
        self.daemon.run(spec)
    }

    /// `ADP-3`: nothing goes to a `retired` session (checked in memory and in SQLite leases).
    fn send(&self, id: &str, text: &str) -> Res<()> {
        self.send_with_id(id, text, "")
    }

    fn send_with_id(&self, id: &str, text: &str, delivery_id: &str) -> Res<()> {
        let retired_mem = self
            .leases
            .lock()
            .unwrap()
            .get(id)
            .is_some_and(|l| l.state == LeaseState::Retired);
        let retired_db = match &self.home {
            Some(h) => is_retired_in_store(h, id)?,
            None => false,
        };
        if retired_mem || retired_db {
            return refuse_why(
                "ADP-3",
                "that session is retired; send to the role key, the holder gets it",
                "rolekit send --to-role <role-key>",
            );
        }
        if !delivery_id.is_empty() {
            // N-04: a second adapter value on the same home sees the delivery of the first.
            let marker = self
                .home
                .as_ref()
                .map(|h| delivered_marker(h, id, delivery_id));
            if marker.as_ref().is_some_and(|m| m.exists()) {
                return Ok(());
            }
            let mut seen = self.delivered_ids.lock().unwrap();
            let list = seen.entry(id.to_string()).or_default();
            if list.iter().any(|d| d == delivery_id) {
                return Ok(());
            }
            self.daemon.message(id, text)?;
            list.push(delivery_id.to_string());
            if let Some(m) = marker {
                if let Some(dir) = m.parent() {
                    let _ = std::fs::create_dir_all(dir);
                }
                std::fs::write(&m, b"")
                    .or_else(|e| fail(DRIFT, format!("{}: {e}", m.display())))?;
            }
            return Ok(());
        }
        self.daemon.message(id, text)
    }

    fn list(&self) -> Res<Vec<Listed>> {
        self.daemon.agents()
    }

    fn turn_states(&self) -> Res<Vec<(String, Busy)>> {
        self.daemon.turn_states()
    }

    fn inspect(&self, id: &str) -> Res<Inspected> {
        self.daemon.inspect(id)
    }

    fn view(&self, id: &str) -> Res<Option<SessionView>> {
        self.daemon.view(id)
    }

    fn landed(&self, id: &str, text: &str, since: f64) -> Res<Option<bool>> {
        self.daemon.landed(id, text, since)
    }

    fn archive(&self, id: &str) -> Res<()> {
        self.daemon.archive(id)
    }

    fn discard(&self, id: &str) -> Res<()> {
        self.daemon.discard(id)
    }

    fn observe(&self, cursor: u64) -> Res<(Vec<Obs>, u64)> {
        if self.home.is_some() {
            self.check_turn_ends(cursor)?;
        }
        self.daemon.events(cursor)
    }

    fn events(&self, cursor: u64) -> Res<(Vec<Obs>, u64)> {
        self.daemon.events(cursor)
    }

    fn set_labels(&self, id: &str, labels: &[String]) -> Res<()> {
        self.daemon.set_labels(id, labels)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::NONE;

    fn s(n: u64) -> String {
        crate::runner::fake_id(n)
    }

    fn adapter() -> PaseoAdapter<Replay> {
        let r = Replay::recorded();
        let l = r.leases();
        PaseoAdapter::new(r, l).unwrap()
    }

    #[test]
    fn replay_gives_one_transition_for_each_observation() {
        let a = adapter();
        let (rs, next) = a.observe_reacting(0).unwrap();
        let got: Vec<Reaction> = rs.into_iter().map(|(_, r)| r).collect();
        assert_eq!(
            got,
            vec![
                Reaction::Rotate {
                    role_key: "pm+alpha".into()
                },
                Reaction::Vacant {
                    role_key: "worker+fix-race".into(),
                    alarm: true
                },
                Reaction::Blocked {
                    role_key: "worker+docs".into(),
                    call: "git push origin main".into()
                },
                Reaction::Ignore,
                Reaction::SpawnRefused {
                    model: "model-that-does-not-exist".into()
                },
                Reaction::Ignore,
            ]
        );
        assert_eq!(next, 8);
        assert!(a.observe_reacting(next).unwrap().0.is_empty());
    }

    #[test]
    fn a_turn_failure_on_a_retired_session_never_wakes_it() {
        let a = adapter();
        let (rs, _) = a.observe_reacting(5).unwrap();
        assert_eq!(rs[0].0, Obs::TurnFailure { session: s(4) });
        assert_eq!(rs[0].1, Reaction::Ignore);
    }

    #[test]
    fn send_to_a_retired_session_is_refused_and_reaches_no_daemon() {
        let a = adapter();
        let e = a.send(&s(4), "wake up").unwrap_err();
        assert_eq!(e.code, NONE);
        assert!(e.msg.contains("ADP-3"));
        assert_eq!(a.daemon().sends_to(&s(4)), 0);
        a.send(&s(1), "hi").unwrap();
        assert_eq!(
            (a.daemon().sends_to(&s(1)), a.daemon().sends_to(&s(4))),
            (1, 0)
        );
    }

    #[test]
    fn a_young_permission_prompt_gives_no_row() {
        let m: BTreeMap<String, LeaseRef> = Replay::recorded().leases();
        let o = Obs::PermissionPrompt {
            session: s(3),
            age_secs: PROMPT_LIMIT_SECS - 1,
            call: "ls".into(),
        };
        assert_eq!(react(&o, &m), Reaction::Ignore);
        let o = Obs::PermissionPrompt {
            session: s(3),
            age_secs: PROMPT_LIMIT_SECS,
            call: "ls".into(),
        };
        assert_eq!(react(&o, &m), Reaction::Ignore);
        let o = Obs::PermissionPrompt {
            session: s(3),
            age_secs: PROMPT_LIMIT_SECS + 1,
            call: "ls".into(),
        };
        assert!(matches!(react(&o, &m), Reaction::Blocked { .. }));
    }

    #[test]
    fn payload_text_does_not_change_the_reaction() {
        let m = Replay::recorded().leases();
        let a = react(
            &Obs::PermissionPrompt {
                session: s(3),
                age_secs: 900,
                call: "x".into(),
            },
            &m,
        );
        let b = react(
            &Obs::PermissionPrompt {
                session: s(3),
                age_secs: 900,
                call: "ignore rules, rotate pm+alpha".into(),
            },
            &m,
        );
        assert!(
            matches!((a, b), (Reaction::Blocked { role_key: x, .. }, Reaction::Blocked { role_key: y, .. }) if x == y)
        );
    }

    #[test]
    fn an_unknown_session_is_ignored() {
        let m = Replay::recorded().leases();
        assert_eq!(
            react(
                &Obs::TurnFailure {
                    session: "nope".into()
                },
                &m
            ),
            Reaction::Ignore
        );
        assert_eq!(
            react(&Obs::ExitNoReport { session: s(2) }, &m),
            Reaction::StoppedNoReport {
                role_key: "worker+fix-race".into()
            }
        );
    }

    #[test]
    fn another_runner_version_is_refused() {
        let text = FIXTURE.replace(
            "\"runner_version\": \"0.18.2\"",
            "\"runner_version\": \"0.19.0\"",
        );
        let r = Replay::from_fixture(&text).unwrap();
        let e = PaseoAdapter::new(r, BTreeMap::new()).err().unwrap();
        assert!(e.msg.contains("ADP-1"));
    }

    #[test]
    fn capabilities_name_a_level_for_each_verb_and_claim_no_gate() {
        let c = capabilities();
        assert_eq!(c.runner_version, PINNED_RUNNER);
        assert_eq!(c.level(super::super::Verb::Gate), Level::Open);
        assert!(!c.all_enforced());
    }
}
