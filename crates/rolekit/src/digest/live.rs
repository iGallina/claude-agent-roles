//! The two jobs of the live digest, over the ledger and the runner: the tick and, apart from it,
//! the stale-tick fallback. A tick that is told a time takes it as the clock of the run.
use super::prompts::Session;
use super::stops::{self, Stops};
use super::watch::{self, Coordinator, PromptAlerts, Stuck};
use super::{Alert, Config, Host, Msg, Route, SendError, feed, store, wire};
use crate::error::{ERR, Fail, Res};
use crate::ledger::wake::{self, TimingTable};
use crate::ledger::{self, verbs};
use crate::runner::{Runner, TIMED_OUT};
use crate::{clock, leases};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

struct LiveHost<'a> {
    conn: &'a Connection,
    runner: &'a dyn Runner,
    table: TimingTable,
    role: &'a str,
    now: i64,
    /// The digest whose send got no answer: its id and the time of the first try.
    unsure: PathBuf,
    /// Printed by the job: alarms, cards and log lines.
    lines: Vec<String>,
}

impl LiveHost<'_> {
    fn holder(&self) -> Option<String> {
        leases::active(self.conn, self.role)
            .ok()??
            .holder_session_id
    }

    fn to_holder(&self) -> Result<String, String> {
        self.holder()
            .ok_or_else(|| format!("no holder of {}", self.role))
    }
}

impl Host for LiveHost<'_> {
    /// The one hold rule of the ledger: a busy turn holds up to `hold_max`. A send never cuts a
    /// turn: the adapter queues it.
    fn free(&mut self) -> bool {
        self.holder().is_some()
            && wake::holds_at(self.conn, self.now, &self.table, self.role).is_ok_and(|h| !h)
    }

    fn has_holder(&mut self) -> bool {
        self.holder().is_some()
    }

    fn send(&mut self, text: &str, _route: Route) -> Result<(), String> {
        let session = self.to_holder()?;
        self.runner.send(&session, text).map_err(|e| e.msg)
    }

    fn send_digest(&mut self, id: &str, text: &str, _route: Route) -> Result<(), SendError> {
        let session = self.to_holder().map_err(SendError::Failed)?;
        let before = std::fs::read_to_string(&self.unsure)
            .ok()
            .and_then(|t| serde_json::from_str::<(String, i64)>(&t).ok())
            .filter(|(of, _)| of == id);
        let at = match before {
            Some((_, at)) => {
                if let Ok(Some(true)) = self.runner.landed(&session, text, at as f64) {
                    let _ = std::fs::remove_file(&self.unsure);
                    return Ok(());
                }
                at
            }
            None => self.now,
        };
        // Written before the send: a run that dies inside it leaves the mark too.
        if let Ok(mark) = serde_json::to_string(&(id, at)) {
            let _ = std::fs::write(&self.unsure, mark);
        }
        let sent = self.runner.send_with_id(&session, text, id).map_err(|e| {
            match e.msg.contains(TIMED_OUT) {
                true => SendError::Unknown(e.msg),
                false => SendError::Failed(e.msg),
            }
        });
        if !matches!(sent, Err(SendError::Unknown(_))) {
            let _ = std::fs::remove_file(&self.unsure);
        }
        sent
    }

    fn alert(&mut self, alert: &Alert) -> bool {
        self.lines.push(format!(
            "ALARM {}: {}. {}",
            alert.key, alert.title, alert.context
        ));
        true
    }

    fn log(&mut self, line: &str) {
        self.lines.push(line.to_string());
    }
}

/// The files of the jobs, beside the store.
fn dir(home: &Path) -> Res<PathBuf> {
    let dir = home.join("digest");
    std::fs::create_dir_all(&dir).map_err(|e| Fail {
        code: ERR,
        msg: format!("{}: {e}", dir.display()),
    })?;
    Ok(dir)
}

const HEALTH: &str = "health.json";

fn message(m: verbs::Msg) -> Msg {
    let path = m.payload_path.unwrap_or_default();
    Msg {
        id: m.id.to_string(),
        at: clock::parse_rfc3339(&m.created_at).unwrap_or_default() as f64,
        from: m.from_role,
        scope: m.scope,
        task: m.task,
        kind: Some(m.kind),
        result: m.verdict,
        text: match path.as_str() {
            "" => String::new(),
            p => std::fs::read(p)
                .map(|b| String::from_utf8_lossy(&b).into_owned())
                .unwrap_or_default(),
        },
        path,
    }
}

/// The queued rows of the role that the digest has not stored yet. A vacant role has no scope to
/// match: all of them, so the fallback can say that they wait.
fn unstored(conn: &Connection, role: &str) -> Res<Vec<Msg>> {
    let Some(stored) = store::stored_rows(conn)? else {
        return Ok(Vec::new());
    };
    let lease = leases::active(conn, role)?;
    let rows = wire::queued(conn, role, lease.as_ref().map(|l| l.scope.as_str()))?;
    Ok(rows
        .into_iter()
        .filter(|m| !stored.iter().any(|s| s.id == m.id.to_string()))
        .map(message)
        .collect())
}

struct Run<'a> {
    conn: Connection,
    config: Config,
    role: String,
    runner: &'a dyn Runner,
    now: i64,
}

impl Run<'_> {
    fn host(&self) -> LiveHost<'_> {
        let home = Path::new(self.conn.path().unwrap_or_default())
            .parent()
            .unwrap_or(Path::new("."));
        LiveHost {
            conn: &self.conn,
            runner: self.runner,
            table: {
                // The digest role may have its own hold ceiling; `load` has checked it.
                let mut table = TimingTable::load_or_neutral(home).0;
                if let Ok(Some(ceiling)) = self.config.ceiling() {
                    table.hold_max = ceiling;
                }
                table
            },
            unsure: home.join("digest/unsure.json"),
            role: &self.role,
            now: self.now,
            lines: Vec::new(),
        }
    }
}

/// `None`: the home has no `digest.json`.
fn open<'a>(home: &Path, runner: &'a dyn Runner, now: i64) -> Res<Option<Run<'a>>> {
    let Some(config) = wire::load(home)? else {
        return Ok(None);
    };
    Ok(Some(Run {
        conn: ledger::open(home)?,
        role: config.role.clone().expect("a loaded config names a role"),
        config,
        runner,
        now,
    }))
}

/// Records what the fallback sent: it writes nothing to the store itself.
fn record_fallback(run: &Run, home: &Path) -> Res<()> {
    let health: watch::Health = std::fs::read_to_string(home.join("digest").join(HEALTH))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    let generation = wire::generation(&run.conn, &run.config)?;
    for id in health.sent().iter().filter_map(|id| id.parse().ok()) {
        wire::record(&run.conn, &run.role, id, generation)?;
    }
    Ok(())
}

/// One run of the digest job: store the new rows of the role, then send what is due.
pub fn tick(home: &Path, runner: &dyn Runner, now: i64) -> Res<Vec<String>> {
    let Some(run) = open(home, runner, now)? else {
        return Ok(Vec::new());
    };
    wake::feed_states_at(&run.conn, runner, now)?;
    // A look that fails is a log line: the digest still goes out.
    let mut failed = Vec::new();
    let mut noted = |what: &str, e: Fail| failed.push(format!("digest: {what}: {}", e.msg));
    let feed = feed::look(&run.conn, home, runner, &run.role, now as f64)
        .map_err(|e| noted("feed", e))
        .ok();
    if let Some(feed) = &feed
        && let Err(e) = door(&run, home, &feed.under)
    {
        noted("door", e);
    }
    if leases::active(&run.conn, &run.role)?.is_some() {
        let rows = unstored(&run.conn, &run.role)?;
        if !rows.is_empty() {
            store::add_all(&run.conn, &run.config, &rows)?;
        }
    }
    record_fallback(&run, home)?;
    if let Err(e) = feed::pull_requests(&run.conn, &run.config, now as f64) {
        noted("pull requests", e);
    }
    let mut host = run.host();
    host.lines = failed;
    store::tick(&run.conn, &run.config, now as f64, None, &mut host)?;
    watch(&run, home, feed.as_ref(), &mut host)?;
    Ok(host.lines)
}

/// The stops of the coordinators under the digest role, before the rows are stored.
fn door(run: &Run, home: &Path, under: &[stops::Under]) -> Res<()> {
    let dir = dir(home)?;
    let first = std::fs::read_to_string(dir.join(WATCH))
        .ok()
        .and_then(|t| serde_json::from_str::<Watch>(&t).ok())
        .is_none();
    let mut seen = read_watch(&dir);
    stops::look(
        &run.conn,
        home,
        &run.role,
        &mut seen.stops,
        under,
        first,
        run.now as f64,
    )?;
    write_watch(&dir, &seen)
}

/// The two watch rules over the lease holders. A line for the digest holder waits while that
/// holder is busy; a line for another session is queued by the adapter and cuts no turn.
fn watch(run: &Run, home: &Path, feed: Option<&feed::Feed>, host: &mut LiveHost) -> Res<()> {
    let now = run.now as f64;
    let own = host.holder();
    watch_pass(
        home,
        feed.map(|f| f.coordinators.as_slice()),
        feed.map(|f| f.sessions.as_slice()),
        own.as_deref(),
        now,
        &mut |to, text| {
            match to {
                Target::Session(id) => return run.runner.send(id, text).is_ok(),
                Target::Coordinator if host.has_holder() => {
                    return host.free() && host.send(text, Route::Plain).is_ok();
                }
                Target::Coordinator | Target::Owner => {}
            }
            host.lines.push(format!("ALARM watch: {text}"));
            true
        },
    )
}

/// One run of the fallback job. It writes files only: a hung tick may hold the write lock.
pub fn fallback(home: &Path, runner: &dyn Runner, now: i64) -> Res<Vec<String>> {
    let Some(run) = open(home, runner, now)? else {
        return Ok(Vec::new());
    };
    let rows = unstored(&run.conn, &run.role)?;
    let health = dir(home)?.join(HEALTH);
    let mut host = run.host();
    store::fallback(
        &run.conn,
        &run.config,
        &health,
        &rows,
        now as f64,
        &mut host,
    )?;
    Ok(host.lines)
}

/// Who a watch line goes to.
#[derive(Debug, PartialEq, Eq)]
pub enum Target {
    /// The holder of the digest role.
    Coordinator,
    Session(String),
    /// Nobody is above: the owner gets a card.
    Owner,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Watch {
    stuck: Stuck,
    prompts: PromptAlerts,
    stops: BTreeMap<String, Stops>,
}

const WATCH: &str = "watch.json";

fn read_watch(dir: &Path) -> Watch {
    std::fs::read_to_string(dir.join(WATCH))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

fn write_watch(dir: &Path, seen: &Watch) -> Res<()> {
    let text = serde_json::to_string(seen).map_err(|e| Fail {
        code: ERR,
        msg: format!("digest watch: {e}"),
    })?;
    crate::store::write_atomic(dir, WATCH, text.as_bytes())
}

/// One look at the coordinators and the prompts, with the state kept between runs. `None`: the
/// feed could not be read, so its state stays. `send` returns `false` to see the line again.
pub fn watch_pass(
    home: &Path,
    coordinators: Option<&[Coordinator]>,
    sessions: Option<&[Session]>,
    own: Option<&str>,
    now: f64,
    send: &mut dyn FnMut(&Target, &str) -> bool,
) -> Res<()> {
    let dir = dir(home)?;
    let mut seen = read_watch(&dir);
    if let Some(coordinators) = coordinators {
        for alert in watch::stuck(&mut seen.stuck, coordinators, now) {
            let to = alert.to.map_or(Target::Owner, Target::Session);
            if send(&to, &alert.text) {
                seen.stuck.sent(&alert.key, now);
            }
        }
    }
    if let Some(sessions) = sessions {
        for alert in watch::unanswered(&mut seen.prompts, sessions, now) {
            // The holder is not told of its own silence: the owner is.
            let mine = own.is_some_and(|id| alert.key.starts_with(&format!("{id}:")));
            let to = match mine {
                true => Target::Owner,
                false => Target::Coordinator,
            };
            if send(&to, &alert.text) {
                seen.prompts.sent(&alert.key);
            }
        }
    }
    write_watch(&dir, &seen)
}
