//! The `cli` adapter: a harness with no daemon. Each session is one child process. A registry
//! file records its labels, pid and state. `send` appends to an inbox file that the process
//! reads (`$ROLEKIT_INBOX`). `ROLEKIT_SESSION` is set in the child environment (`RUN-2`).
use super::{Adapter, Capabilities, Inspected, Level, Listed, Obs, SpawnSpec, check_labels};
use crate::error::{DRIFT, ERR, Res, fail};
use crate::runner::{Agent, fake_id};
use crate::store::write_atomic;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::Write;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;

/// The registry format that this adapter reads and writes. Bump it on a change of shape.
pub const PINNED_RUNNER: &str = "cli-registry-1";
const REGISTRY: &str = "cli-adapter.json";

/// No hook sits between a child process and its tools, so every verb is `detected` at best, and
/// `gate` is `open`.
pub fn capabilities() -> Capabilities {
    Capabilities::new(
        "cli",
        PINNED_RUNNER,
        [
            Level::Detected,
            Level::Detected,
            Level::Detected,
            Level::Detected,
            Level::Detected,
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
}

impl CliAdapter {
    /// `dir` holds the registry and the inboxes. `cmd` is the command line of one session.
    pub fn new(dir: &Path, cmd: Vec<String>) -> Res<CliAdapter> {
        if cmd.is_empty() {
            return fail(ERR, "cli adapter needs a command");
        }
        std::fs::create_dir_all(dir.join("inbox"))
            .or_else(|e| fail(DRIFT, format!("{}: {e}", dir.display())))?;
        Ok(CliAdapter {
            dir: dir.to_path_buf(),
            cmd,
            children: Mutex::new(BTreeMap::new()),
        })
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
    /// zombie counts as dead. Another process is checked with `kill -0`.
    fn alive(&self, id: &str, rec: &Rec) -> bool {
        if let Some(c) = self.children.lock().unwrap().get_mut(id) {
            return matches!(c.try_wait(), Ok(None));
        }
        rec.pid != 0
            && Command::new("kill")
                .arg("-0")
                .arg(rec.pid.to_string())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|s| s.success())
    }
}

impl Adapter for CliAdapter {
    fn capabilities(&self) -> Capabilities {
        capabilities()
    }

    fn spawn(&self, spec: &SpawnSpec) -> Res<String> {
        check_labels(spec)?;
        let mut reg = self.load()?;
        reg.next += 1;
        let id = fake_id(reg.next);
        let inbox = self.inbox(&id);
        std::fs::write(&inbox, b"")
            .or_else(|e| fail(DRIFT, format!("{}: {e}", inbox.display())))?;
        let child = Command::new(&self.cmd[0])
            .args(&self.cmd[1..])
            .env("ROLEKIT_SESSION", &id)
            .env("ROLEKIT_INBOX", &inbox)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()
            .or_else(|e| fail(ERR, format!("{}: {e}", self.cmd[0])))?;
        let pid = child.id();
        self.children.lock().unwrap().insert(id.clone(), child);
        reg.agents.insert(
            id.clone(),
            Rec {
                labels: spec.labels.clone(),
                pid,
                ..Rec::default()
            },
        );
        self.save(&reg)?;
        Ok(id)
    }

    fn send(&self, id: &str, text: &str) -> Res<()> {
        let reg = self.load()?;
        match reg.agents.get(id) {
            Some(r) if !r.archived && self.alive(id, r) => {
                let p = self.inbox(id);
                let mut f = std::fs::OpenOptions::new()
                    .append(true)
                    .open(&p)
                    .or_else(|e| fail(DRIFT, format!("{}: {e}", p.display())))?;
                writeln!(f, "{}", text.replace('\n', "\\n"))
                    .or_else(|e| fail(DRIFT, format!("{}: {e}", p.display())))
            }
            Some(_) => fail(DRIFT, format!("session {id} is not live")),
            None => fail(DRIFT, format!("session {id} not found")),
        }
    }

    fn list(&self) -> Res<Vec<Listed>> {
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
    }

    fn inspect(&self, id: &str) -> Res<Inspected> {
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
    }

    fn archive(&self, id: &str) -> Res<()> {
        let mut reg = self.load()?;
        let Some(rec) = reg.agents.get_mut(id) else {
            return fail(DRIFT, format!("session {id} not found"));
        };
        if !rec.archived {
            rec.archived = true;
            let pid = rec.pid;
            if let Some(mut c) = self.children.lock().unwrap().remove(id) {
                let _ = c.kill();
                let _ = c.wait();
            } else if pid != 0 {
                let _ = Command::new("kill")
                    .arg(pid.to_string())
                    .stderr(Stdio::null())
                    .status();
            }
            self.save(&reg)?;
        }
        Ok(())
    }

    /// A session whose process is gone and that `rolekit` did not archive is `exit with no
    /// report`: one event, once. The adapter cannot see a report, so the lease layer drops the
    /// event when a report row exists.
    fn observe(&self, cursor: u64) -> Res<(Vec<Obs>, u64)> {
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
    }
}

impl Drop for CliAdapter {
    /// A child that nobody archived dies with the adapter in tests; a real run archives first.
    fn drop(&mut self) {
        if std::env::var_os("ROLEKIT_CLI_KEEP").is_none() {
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
