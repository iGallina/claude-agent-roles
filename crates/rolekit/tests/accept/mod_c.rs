//! Shared black-box harness for Lane accept-c (Phases 5 and 6 acceptance tests).
//!
//! Every test spawns the compiled `rolekit` binary offline against a fresh temp `ROLEKIT_HOME`,
//! injected clock `ROLEKIT_NOW`, and the `fake` adapter (unless a test targets `cli` or `paseo`).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

pub const DEFAULT_NOW: &str = "2026-01-31T12:00:00Z";

pub struct Run {
    pub code: i32,
    pub out: String,
    pub err: String,
}

impl Run {
    pub fn combined(&self) -> String {
        format!("{}\n{}", self.out, self.err)
    }

    pub fn assert_ok(&self, ctx: &str) {
        assert_eq!(
            self.code, 0,
            "{ctx}: expected exit 0, got {}\nstdout:\n{}\nstderr:\n{}",
            self.code, self.out, self.err
        );
    }

    /// SPEC GEN-3: exit 2 when a requirement refuses a command; output names the requirement ID
    /// or refusal reason.
    pub fn assert_refused(&self, req_id: &str, ctx: &str) {
        assert_eq!(
            self.code, 2,
            "{ctx}: expected refusal exit 2 ({req_id}), got {}\nstdout:\n{}\nstderr:\n{}",
            self.code, self.out, self.err
        );
        let all = self.combined();
        // F-09: a refusal names its requirement id; any other message is not the refusal asked for.
        assert!(
            all.contains(req_id),
            "{ctx}: expected requirement ID {req_id}, got:\n{all}"
        );
    }
}

pub struct Sandbox {
    home: tempfile::TempDir,
    user: tempfile::TempDir,
    now: String,
    runner: String,
}

impl Sandbox {
    pub fn new() -> Self {
        Self {
            home: tempfile::tempdir().expect("temp ROLEKIT_HOME"),
            user: tempfile::tempdir().expect("temp HOME"),
            now: DEFAULT_NOW.to_string(),
            runner: "fake".to_string(),
        }
    }

    pub fn home(&self) -> &Path {
        self.home.path()
    }

    pub fn user_home(&self) -> &Path {
        self.user.path()
    }

    pub fn set_now(&mut self, ts: &str) {
        self.now = ts.to_string();
    }

    pub fn set_runner(&mut self, runner: &str) {
        self.runner = runner.to_string();
    }

    /// Runs `rolekit init --sandbox` per SPEC GEN-2 and asserts exit 0.
    pub fn init_sandbox(&self) -> Run {
        let r = self.run(&["init", "--sandbox"]);
        r.assert_ok("rolekit init --sandbox");
        r
    }

    pub fn run(&self, args: &[&str]) -> Run {
        self.run_env(args, &[])
    }

    pub fn run_as(&self, session_id: &str, args: &[&str]) -> Run {
        self.run_env(args, &[("ROLEKIT_SESSION", session_id)])
    }

    pub fn run_env(&self, args: &[&str], extra: &[(&str, &str)]) -> Run {
        let mut c = Command::new(env!("CARGO_BIN_EXE_rolekit"));
        c.args(args)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", self.user.path())
            .env("ROLEKIT_HOME", self.home.path())
            .env("ROLEKIT_NOW", &self.now)
            .env("ROLEKIT_RUNNER", &self.runner);
        for (k, v) in extra {
            c.env(k, v);
        }
        let o = c.output().expect("spawn rolekit binary");
        Run {
            code: o.status.code().unwrap_or(-1),
            out: String::from_utf8_lossy(&o.stdout).into_owned(),
            err: String::from_utf8_lossy(&o.stderr).into_owned(),
        }
    }

    /// Spawns a child `rolekit` process without waiting, for concurrency tests.
    pub fn spawn_child(&self, args: &[&str], extra: &[(&str, &str)]) -> std::process::Child {
        let mut c = Command::new(env!("CARGO_BIN_EXE_rolekit"));
        c.args(args)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", self.user.path())
            .env("ROLEKIT_HOME", self.home.path())
            .env("ROLEKIT_NOW", &self.now)
            .env("ROLEKIT_RUNNER", &self.runner)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        for (k, v) in extra {
            c.env(k, v);
        }
        c.spawn().expect("spawn concurrent rolekit binary")
    }

    pub fn write_file(&self, rel: &str, content: &str) -> PathBuf {
        let p = self.home.path().join(rel);
        if let Some(parent) = p.parent() {
            fs::create_dir_all(parent).expect("create fixture parent dir");
        }
        fs::write(&p, content).expect("write fixture file");
        p
    }
}

/// Repository root derived from `CARGO_MANIFEST_DIR` (`crates/rolekit` -> repo root).
pub fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates dir")
        .parent()
        .expect("repo root")
        .to_path_buf()
}

/// Returns true if `text` contains any 8-4-4-4-12 hex UUID-shaped session identifier.
pub fn has_uuid_like(text: &str) -> bool {
    let bytes = text.as_bytes();
    if bytes.len() < 36 {
        return false;
    }
    for i in 0..=(bytes.len() - 36) {
        let win = &bytes[i..i + 36];
        let dashes = win[8] == b'-' && win[13] == b'-' && win[18] == b'-' && win[23] == b'-';
        if !dashes {
            continue;
        }
        let hex_ok = win
            .iter()
            .enumerate()
            .all(|(idx, b)| matches!(idx, 8 | 13 | 18 | 23) || b.is_ascii_hexdigit());
        if hex_ok {
            return true;
        }
    }
    false
}

/// Finds a SQLite store file under `home` (`*.db`, `*.sqlite`, `*.sqlite3`, or `rolekit.db`).
pub fn find_store_file(home: &Path) -> Option<PathBuf> {
    let entries = fs::read_dir(home).ok()?;
    for entry in entries.flatten() {
        let p = entry.path();
        if !p.is_file() {
            continue;
        }
        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if name.ends_with(".db") || name.ends_with(".sqlite") || name.ends_with(".sqlite3") {
            return Some(p);
        }
    }
    None
}
