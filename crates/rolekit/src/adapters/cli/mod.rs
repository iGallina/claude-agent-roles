//! The `cli` adapter: a harness with no daemon. Each session is one child process. A registry
//! file records its labels, pid and state. `send` appends to an inbox file that the process
//! reads (`$ROLEKIT_INBOX`). `ROLEKIT_SESSION` is set in the child environment (`RUN-2`).
use super::{Adapter, Capabilities, Inspected, Level, Listed, Obs, SpawnSpec, check_labels};
use crate::error::{DRIFT, ERR, Res, fail};
use crate::runner::Agent;
use crate::store::write_atomic;
use fs2::FileExt;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

/// The registry format that this adapter reads and writes. Bump it on a change of shape.
pub const PINNED_RUNNER: &str = "cli-registry-1";
const REGISTRY: &str = "cli-adapter.json";
const LOCK_FILE: &str = "cli-adapter.lock";

/// Generate a non-guessable UUIDv4-shaped session id (`RUN-2`, F-73).
pub fn random_session_id() -> String {
    let mut b = [0u8; 16];
    let ok = std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut b))
        .is_ok();
    if !ok {
        static FALLBACK: AtomicU64 = AtomicU64::new(1);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let seq = FALLBACK.fetch_add(1, Ordering::Relaxed) as u128;
        let pid = std::process::id() as u128;
        let mixed = nanos ^ (seq.wrapping_mul(0x9e3779b97f4a7c15)) ^ (pid << 64);
        b = mixed.to_le_bytes();
    }
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0],
        b[1],
        b[2],
        b[3],
        b[4],
        b[5],
        b[6],
        b[7],
        b[8],
        b[9],
        b[10],
        b[11],
        b[12],
        b[13],
        b[14],
        b[15]
    )
}

/// Process start timestamp from `ps`, used to detect PID reuse before signalling (F-73).
fn process_start_stamp(pid: u32) -> Option<String> {
    if pid == 0 {
        return None;
    }
    let out = Command::new("ps")
        .args(["-o", "lstart=", "-p", &pid.to_string()])
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!s.is_empty()).then_some(s)
}

/// Only `report` has an observation detector (`ExitNoReport`); all other verbs declare `open`
/// (`ADP-1`, `ADP-5`, F-72).
pub fn capabilities() -> Capabilities {
    Capabilities::new(
        "cli",
        PINNED_RUNNER,
        [
            Level::Open,
            Level::Open,
            Level::Detected,
            Level::Open,
            Level::Open,
            Level::Open,
        ],
    )
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
struct Rec {
    labels: Vec<String>,
    pid: u32,
    archived: bool,
    /// An archive that `rolekit` did not ask for was seen, or a failure was seen: reported once.
    #[serde(default)]
    reported: bool,
    /// Process start timestamp captured at spawn, to guard against PID reuse (F-73).
    #[serde(default)]
    started_at: Option<String>,
    /// Delivery ids already accepted for this session (MSG-2).
    #[serde(default)]
    delivered_ids: Vec<String>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Registry {
    next: u64,
    agents: BTreeMap<String, Rec>,
    /// Events that `observe` serves by cursor. Append-only.
    #[serde(default)]
    events: Vec<EventRec>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct EventRec {
    kind: String,
    session: String,
}

pub struct CliAdapter {
    dir: PathBuf,
    cmd: Vec<String>,
    children: Mutex<BTreeMap<String, Child>>,
    reg_lock: Mutex<()>,
    keep_children: bool,
}

impl CliAdapter {
    /// `dir` holds the registry and the inboxes. `cmd` is the command line of one session.
    pub fn new(dir: &Path, cmd: Vec<String>) -> Res<CliAdapter> {
        Self::build(dir, cmd, false)
    }

    /// Like `new`, but leaves spawned child processes alive when the adapter drops (for CLI runs).
    pub fn new_persistent(dir: &Path, cmd: Vec<String>) -> Res<CliAdapter> {
        Self::build(dir, cmd, true)
    }

    fn build(dir: &Path, cmd: Vec<String>, keep_children: bool) -> Res<CliAdapter> {
        if cmd.is_empty() {
            return fail(ERR, "cli adapter needs a command");
        }
        std::fs::create_dir_all(dir.join("inbox"))
            .or_else(|e| fail(DRIFT, format!("{}: {e}", dir.display())))?;
        Ok(CliAdapter {
            dir: dir.to_path_buf(),
            cmd,
            children: Mutex::new(BTreeMap::new()),
            reg_lock: Mutex::new(()),
            keep_children,
        })
    }

    fn with_lock<T>(&self, f: impl FnOnce() -> Res<T>) -> Res<T> {
        let _guard = self.reg_lock.lock().unwrap();
        let lock_path = self.dir.join(LOCK_FILE);
        let file = std::fs::OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&lock_path)
            .or_else(|e| fail(DRIFT, format!("{}: {e}", lock_path.display())))?;
        file.lock_exclusive()
            .or_else(|e| fail(DRIFT, format!("lock {}: {e}", lock_path.display())))?;
        let res = f();
        let _ = file.unlock();
        res
    }

    fn load(&self) -> Res<Registry> {
        let p = self.dir.join(REGISTRY);
        match std::fs::read_to_string(&p) {
            Ok(t) => serde_json::from_str(&t)
                .or_else(|e| fail(DRIFT, format!("{} is corrupt: {e}", p.display()))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Registry::default()),
            Err(e) => fail(DRIFT, format!("{}: {e}", p.display())),
        }
    }

    fn save(&self, r: &Registry) -> Res<()> {
        write_atomic(
            &self.dir,
            REGISTRY,
            &serde_json::to_vec_pretty(r).expect("registry serializes"),
        )
    }

    fn inbox(&self, id: &str) -> PathBuf {
        self.dir.join("inbox").join(format!("{id}.txt"))
    }

    /// Is the process of this record running? An owned child is checked with `try_wait`, so a
    /// zombie counts as dead. Another process is checked with `kill -0` and its start timestamp.
    fn alive(&self, id: &str, rec: &Rec) -> bool {
        if let Some(c) = self.children.lock().unwrap().get_mut(id) {
            return matches!(c.try_wait(), Ok(None));
        }
        if rec.pid == 0 {
            return false;
        }
        let running = Command::new("kill")
            .arg("-0")
            .arg(rec.pid.to_string())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        if !running {
            return false;
        }
        if let Some(expected) = &rec.started_at {
            return process_start_stamp(rec.pid).as_deref() == Some(expected.as_str());
        }
        true
    }
}

impl Adapter for CliAdapter {
    fn capabilities(&self) -> Capabilities {
        capabilities()
    }

    fn spawn(&self, spec: &SpawnSpec) -> Res<String> {
        check_labels(spec)?;
        self.with_lock(|| {
            let mut reg = self.load()?;
            let mut id = random_session_id();
            while reg.agents.contains_key(&id) {
                id = random_session_id();
            }
            let inbox = self.inbox(&id);
            std::fs::write(&inbox, b"")
                .or_else(|e| fail(DRIFT, format!("{}: {e}", inbox.display())))?;

            let conformance_exit = spec
                .options
                .get("conformance_trigger")
                .is_some_and(|v| v == "exit_no_report");
            let mut command = if conformance_exit {
                let probe = spec
                    .options
                    .get("conformance_probe")
                    .cloned()
                    .unwrap_or_default();
                let mut c = Command::new("sh");
                c.args([
                    "-c",
                    "if [ -n \"$1\" ]; then printf %s \"$ROLEKIT_SESSION\" > \"$1\"; fi",
                    "--",
                    &probe,
                ]);
                c
            } else {
                let mut c = Command::new(&self.cmd[0]);
                c.args(&self.cmd[1..]);
                c
            };
            let child = command
                .env("ROLEKIT_SESSION", &id)
                .env("ROLEKIT_INBOX", &inbox)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .process_group(0)
                .spawn()
                .or_else(|e| fail(ERR, format!("{}: {e}", self.cmd[0])))?;
            let pid = child.id();
            let started_at = process_start_stamp(pid);
            self.children.lock().unwrap().insert(id.clone(), child);
            reg.agents.insert(
                id.clone(),
                Rec {
                    labels: spec.labels.clone(),
                    pid,
                    started_at,
                    ..Rec::default()
                },
            );
            self.save(&reg)?;
            Ok(id)
        })
    }

    fn send(&self, id: &str, text: &str) -> Res<()> {
        self.send_with_id(id, text, "")
    }

    fn send_with_id(&self, id: &str, text: &str, delivery_id: &str) -> Res<()> {
        self.with_lock(|| {
            let mut reg = self.load()?;
            let Some(r) = reg.agents.get_mut(id) else {
                return fail(DRIFT, format!("session {id} not found"));
            };
            if r.archived || !self.alive(id, r) {
                return fail(DRIFT, format!("session {id} is not live"));
            }
            if !delivery_id.is_empty() && r.delivered_ids.iter().any(|d| d == delivery_id) {
                return Ok(());
            }
            let p = self.inbox(id);
            let mut f = std::fs::OpenOptions::new()
                .append(true)
                .open(&p)
                .or_else(|e| fail(DRIFT, format!("{}: {e}", p.display())))?;
            writeln!(f, "{}", text.replace('\n', "\\n"))
                .or_else(|e| fail(DRIFT, format!("{}: {e}", p.display())))?;
            if !delivery_id.is_empty() {
                r.delivered_ids.push(delivery_id.to_string());
                self.save(&reg)?;
            }
            Ok(())
        })
    }

    fn list(&self) -> Res<Vec<Listed>> {
        self.with_lock(|| {
            let reg = self.load()?;
            Ok(reg
                .agents
                .iter()
                .filter(|(id, r)| !r.archived && self.alive(id, r))
                .map(|(id, r)| Listed {
                    id: id.clone(),
                    labels: r.labels.clone(),
                })
                .collect())
        })
    }

    fn inspect(&self, id: &str) -> Res<Inspected> {
        self.with_lock(|| {
            let reg = self.load()?;
            Ok(match reg.agents.get(id) {
                None => Inspected {
                    state: Agent::NotFound,
                    context_size: 0,
                    turn_healthy: false,
                    open_prompt_age_secs: None,
                    labels: vec![],
                },
                Some(r) => {
                    let alive = !r.archived && self.alive(id, r);
                    let size = std::fs::metadata(self.inbox(id))
                        .map(|m| m.len())
                        .unwrap_or(0);
                    Inspected {
                        state: if r.archived || !alive {
                            Agent::Archived
                        } else {
                            Agent::Live
                        },
                        context_size: size,
                        turn_healthy: alive,
                        open_prompt_age_secs: None,
                        labels: r.labels.clone(),
                    }
                }
            })
        })
    }

    fn archive(&self, id: &str) -> Res<()> {
        self.with_lock(|| {
            let mut reg = self.load()?;
            let Some(rec) = reg.agents.get_mut(id) else {
                return fail(DRIFT, format!("session {id} not found"));
            };
            if !rec.archived {
                rec.archived = true;
                let pid = rec.pid;
                let expected_start = rec.started_at.clone();
                if let Some(mut c) = self.children.lock().unwrap().remove(id) {
                    let _ = c.kill();
                    let _ = c.wait();
                } else if pid != 0 {
                    // Guard against PID reuse (F-73): only signal when process identity matches.
                    let same_proc = expected_start
                        .as_deref()
                        .is_none_or(|exp| process_start_stamp(pid).as_deref() == Some(exp));
                    if same_proc {
                        let _ = Command::new("kill")
                            .arg(pid.to_string())
                            .stderr(Stdio::null())
                            .status();
                    }
                }
                self.save(&reg)?;
            }
            Ok(())
        })
    }

    /// A session whose process is gone and that `rolekit` did not archive is `exit with no
    /// report`: one event, once. The adapter cannot see a report, so the lease layer drops the
    /// event when a report row exists.
    fn observe(&self, cursor: u64) -> Res<(Vec<Obs>, u64)> {
        self.with_lock(|| {
            let mut reg = self.load()?;
            let mut changed = false;
            let gone: Vec<String> = reg
                .agents
                .iter()
                .filter(|(id, r)| !r.archived && !r.reported && !self.alive(id, r))
                .map(|(id, _)| id.clone())
                .collect();
            for id in gone {
                reg.agents.get_mut(&id).expect("listed above").reported = true;
                reg.events.push(EventRec {
                    kind: "exit_no_report".into(),
                    session: id,
                });
                changed = true;
            }
            if changed {
                self.save(&reg)?;
            }
            let from = (cursor as usize).min(reg.events.len());
            let out = reg.events[from..]
                .iter()
                .map(|e| Obs::ExitNoReport {
                    session: e.session.clone(),
                })
                .collect();
            Ok((out, reg.events.len() as u64))
        })
    }

    fn set_labels(&self, id: &str, labels: &[String]) -> Res<()> {
        self.with_lock(|| {
            let mut reg = self.load()?;
            let Some(r) = reg.agents.get_mut(id) else {
                return fail(DRIFT, format!("session {id} not found"));
            };
            if r.archived || !self.alive(id, r) {
                return fail(DRIFT, format!("session {id} is not live"));
            }
            for l in labels {
                let name = l.split('=').next().unwrap_or(l);
                r.labels.retain(|x| x.split('=').next() != Some(name));
                r.labels.push(l.clone());
            }
            self.save(&reg)
        })
    }
}

impl Drop for CliAdapter {
    /// A child that nobody archived dies with the adapter in tests; a real run archives first.
    fn drop(&mut self) {
        if !self.keep_children && std::env::var_os("ROLEKIT_CLI_KEEP").is_none() {
            for (_, mut c) in std::mem::take(&mut *self.children.lock().unwrap()) {
                let _ = c.kill();
                let _ = c.wait();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapters::conformance;

    fn adapter(d: &Path) -> CliAdapter {
        CliAdapter::new(d, vec!["sleep".into(), "30".into()]).unwrap()
    }

    fn spec() -> SpawnSpec {
        SpawnSpec {
            labels: vec![
                "role=worker+t".into(),
                "spawned_by_role=pm+t".into(),
                "scope=t".into(),
            ],
            ..SpawnSpec::default()
        }
    }

    #[test]
    fn cli_passes_conformance() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(conformance(&adapter(d.path())), Ok(()));
    }

    #[test]
    fn send_lands_in_the_inbox_file() {
        let d = tempfile::tempdir().unwrap();
        let a = adapter(d.path());
        let id = a.spawn(&spec()).unwrap();
        a.send(&id, "one\ntwo").unwrap();
        let t = std::fs::read_to_string(d.path().join("inbox").join(format!("{id}.txt"))).unwrap();
        assert_eq!(t, "one\\ntwo\n");
        a.archive(&id).unwrap();
    }

    #[test]
    fn a_process_that_exits_gives_one_exit_no_report_event() {
        let d = tempfile::tempdir().unwrap();
        let a = CliAdapter::new(d.path(), vec!["true".into()]).unwrap();
        let id = a.spawn(&spec()).unwrap();
        for _ in 0..50 {
            if a.inspect(&id).unwrap().state != Agent::Live {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let (o, c) = a.observe(0).unwrap();
        assert_eq!(o, vec![Obs::ExitNoReport { session: id }]);
        assert!(a.observe(c).unwrap().0.is_empty());
    }

    #[test]
    fn declares_no_gate_and_pins_a_version() {
        let c = capabilities();
        assert_eq!(c.level(crate::adapters::Verb::Gate), Level::Open);
        assert_eq!(c.runner_version, PINNED_RUNNER);
    }

    #[test]
    fn the_child_sees_its_session_id() {
        let d = tempfile::tempdir().unwrap();
        let out = d.path().join("seen.txt");
        let script = format!(
            "printf %s \"$ROLEKIT_SESSION\" > {}; sleep 30",
            out.display()
        );
        let a = CliAdapter::new(d.path(), vec!["sh".into(), "-c".into(), script]).unwrap();
        let id = a.spawn(&spec()).unwrap();
        for _ in 0..50 {
            if out.exists()
                && std::fs::metadata(&out)
                    .map(|m| m.len() > 0)
                    .unwrap_or(false)
            {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert_eq!(std::fs::read_to_string(&out).unwrap(), id);
        a.archive(&id).unwrap();
    }
}
