//! Shared helper of the accept-a lane (phases 1 and 2). Black box: each test spawns the `rolekit`
//! binary with a temp `ROLEKIT_HOME`, a temp `HOME`, a temp working directory, the `fake` adapter
//! and an injected clock (`ROLEKIT_NOW`).
//!
//! Interfaces this helper assumes (one place to change each):
//! - the store is the one file under `ROLEKIT_HOME` that starts with the SQLite header; the tests
//!   read it with the `sqlite3` CLI (read-only, JSON) by the column names of the SPEC Field names table;
//! - fake adapter observations come from `rolekit::runner::Fake::persisted(home)`;
//! - phase 2 binds a role key to a session with `rolekit set <key> <id> --name N --desc D`
//!   (the plan keeps `resolve` and `set`), and writes `roster.json` with the role types the
//!   drills use (`ledger_roster`).
#![allow(dead_code)]

use rolekit::runner::{Fake, Runner};
use serde_json::Value;
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::process::Command;

/// `T0` of the drills.
pub const T0: &str = "2026-01-31T12:00:00Z";

/// `T0` plus `secs` seconds, as RFC 3339 UTC.
pub fn t0_plus(secs: i64) -> String {
    rolekit::clock::rfc3339(rolekit::clock::parse_rfc3339(T0).unwrap() + secs)
}

/// A UUID-shaped string built at run time (the leak scan refuses UUID literals in the repo).
pub fn uuid_shaped(n: u32) -> String {
    format!(
        "{n:08x}-{:04x}-4{:03x}-8{:03x}-{:012x}",
        n & 0xffff,
        n & 0xfff,
        n & 0xfff,
        n
    )
}

pub struct Run {
    pub code: i32,
    pub out: String,
    pub err: String,
}

impl Run {
    /// Stdout lines that start with `prefix`.
    pub fn lines(&self, prefix: &str) -> Vec<String> {
        self.out
            .lines()
            .filter(|l| l.starts_with(prefix))
            .map(str::to_string)
            .collect()
    }
    pub fn first_line(&self) -> &str {
        self.out.lines().next().unwrap_or("")
    }
    pub fn all(&self) -> String {
        format!(
            "exit {}\n--- stdout\n{}--- stderr\n{}",
            self.code, self.out, self.err
        )
    }
}

pub struct Sandbox {
    home: tempfile::TempDir,
    user: tempfile::TempDir,
    cwd: tempfile::TempDir,
    /// `XDG_CONFIG_HOME`: holds the operator token file (F-01), apart from every checked dir.
    cfg: tempfile::TempDir,
    now: RefCell<String>,
}

impl Sandbox {
    /// A temp home with no `init`.
    pub fn bare() -> Sandbox {
        Sandbox {
            home: tempfile::tempdir().unwrap(),
            user: tempfile::tempdir().unwrap(),
            cwd: tempfile::tempdir().unwrap(),
            cfg: tempfile::tempdir().unwrap(),
            now: RefCell::new(T0.to_string()),
        }
    }

    /// A temp home after `rolekit init --sandbox`.
    pub fn new() -> Sandbox {
        let s = Sandbox::bare();
        s.ok(&["init", "--sandbox"]);
        s
    }

    pub fn home(&self) -> &Path {
        self.home.path()
    }
    pub fn user_home(&self) -> &Path {
        self.user.path()
    }
    pub fn cwd(&self) -> &Path {
        self.cwd.path()
    }

    /// Sets the clock (`ROLEKIT_NOW`) for each later call.
    pub fn set_now(&self, t: &str) {
        *self.now.borrow_mut() = t.to_string();
    }

    /// The binary with a clean environment. `home` = None leaves `ROLEKIT_HOME` unset.
    pub fn command(&self, args: &[&str], env: &[(&str, &str)], home: Option<&Path>) -> Run {
        let mut c = Command::new(env!("CARGO_BIN_EXE_rolekit"));
        c.args(args)
            .current_dir(self.cwd())
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("HOME", self.user_home())
            .env("XDG_CONFIG_HOME", self.cfg.path())
            .env("ROLEKIT_RUNNER", "fake")
            .env("ROLEKIT_NOW", self.now.borrow().as_str());
        if let Some(h) = home {
            c.env("ROLEKIT_HOME", h);
        }
        for (k, v) in env {
            c.env(k, v);
        }
        let o = c.output().unwrap();
        // D8: a live home needs the operator token that `operator init` made for it: make it
        // right after the `init` of a live home (the operator's account, outside the home).
        if args == ["init"]
            && o.status.success()
            && let Some(h) = home
            && !h.join(".sandbox").exists()
            && !self
                .cfg
                .path()
                .join("rolekit")
                .join("operator-token")
                .exists()
        {
            let i = Command::new(env!("CARGO_BIN_EXE_rolekit"))
                .args(["operator", "init"])
                .env_clear()
                .env("HOME", self.user_home())
                .env("XDG_CONFIG_HOME", self.cfg.path())
                .env("ROLEKIT_HOME", h)
                .output()
                .unwrap();
            assert!(i.status.success(), "operator init failed");
        }
        Run {
            code: o.status.code().unwrap_or(-1),
            out: String::from_utf8_lossy(&o.stdout).into_owned(),
            err: String::from_utf8_lossy(&o.stderr).into_owned(),
        }
    }

    pub fn run_env(&self, args: &[&str], env: &[(&str, &str)]) -> Run {
        self.command(args, env, Some(self.home()))
    }

    /// An operator call (no `ROLEKIT_SESSION`).
    pub fn run(&self, args: &[&str]) -> Run {
        self.run_env(args, &[])
    }

    /// A call from session `sid` (`ROLEKIT_SESSION` = `sid`).
    pub fn as_session(&self, sid: &str, args: &[&str]) -> Run {
        self.run_env(args, &[("ROLEKIT_SESSION", sid)])
    }

    /// `run`, and asserts exit 0.
    pub fn ok(&self, args: &[&str]) -> Run {
        let r = self.run(args);
        assert_eq!(r.code, 0, "rolekit {args:?}\n{}", r.all());
        r
    }

    /// `as_session`, and asserts exit 0.
    pub fn ok_as(&self, sid: &str, args: &[&str]) -> Run {
        let r = self.as_session(sid, args);
        assert_eq!(r.code, 0, "rolekit {args:?} as {sid}\n{}", r.all());
        r
    }

    /// Writes a file under the temp working directory and returns its path.
    pub fn file(&self, name: &str, text: &str) -> String {
        let p = self.cwd().join(name);
        std::fs::write(&p, text).unwrap();
        p.to_string_lossy().into_owned()
    }

    // ---- store ----

    /// Each file under `ROLEKIT_HOME` (recursive) that starts with the SQLite header.
    pub fn sqlite_files(&self) -> Vec<PathBuf> {
        let mut out = vec![];
        let mut dirs = vec![self.home().to_path_buf()];
        while let Some(d) = dirs.pop() {
            for e in std::fs::read_dir(&d).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() {
                    dirs.push(p);
                } else if std::fs::read(&p)
                    .map(|b| b.starts_with(b"SQLite format 3\0"))
                    .unwrap_or(false)
                {
                    out.push(p);
                }
            }
        }
        out
    }

    /// The one store file.
    pub fn store(&self) -> PathBuf {
        let f = self.sqlite_files();
        assert_eq!(
            f.len(),
            1,
            "expected one SQLite file under ROLEKIT_HOME, found {f:?}"
        );
        f.into_iter().next().unwrap()
    }

    /// Rows of a read-only query on the store, as JSON objects.
    pub fn sql(&self, query: &str) -> Vec<Value> {
        let o = Command::new("sqlite3")
            .arg("-readonly")
            .arg("-json")
            .arg(self.store())
            .arg(query)
            .output()
            .unwrap();
        assert!(
            o.status.success(),
            "sqlite3 {query}: {}",
            String::from_utf8_lossy(&o.stderr)
        );
        let t = String::from_utf8_lossy(&o.stdout);
        if t.trim().is_empty() {
            vec![]
        } else {
            serde_json::from_str(&t).unwrap()
        }
    }

    /// One scalar from the store.
    pub fn scalar(&self, query: &str) -> Value {
        let rows = self.sql(query);
        let row = rows.first().unwrap_or_else(|| panic!("no row for {query}"));
        row.as_object().unwrap().values().next().cloned().unwrap()
    }

    /// The `monitors` row of `name`.
    pub fn monitor(&self, name: &str) -> Value {
        let rows = self.sql(&format!("SELECT * FROM monitors WHERE name = '{name}'"));
        assert_eq!(rows.len(), 1, "monitor {name}: {rows:?}");
        rows[0].clone()
    }

    /// Count of rows of `table` that match `where_`.
    pub fn count(&self, table: &str, where_: &str) -> i64 {
        self.scalar(&format!("SELECT COUNT(*) AS n FROM {table} WHERE {where_}"))
            .as_i64()
            .unwrap()
    }

    // ---- fake adapter ----

    fn fake(&self) -> Fake {
        Fake::persisted(self.home()).unwrap()
    }

    /// Starts a fake session with these labels and returns its id.
    pub fn fake_spawn(&self, labels: &[&str]) -> String {
        let l: Vec<String> = labels.iter().map(|s| s.to_string()).collect();
        self.fake().spawn(&l).unwrap()
    }

    /// Messages that the fake adapter delivered to session `id`.
    pub fn inbox(&self, id: &str) -> Vec<String> {
        self.fake().inbox(id)
    }

    /// Live fake sessions that carry every label.
    pub fn sessions(&self, labels: &[&str]) -> Vec<String> {
        let l: Vec<String> = labels.iter().map(|s| s.to_string()).collect();
        self.fake().list(&l).unwrap()
    }

    /// Model wakes in the fake adapter: each session it started plus each message it delivered,
    /// including sessions that were later archived.
    pub fn wakes(&self) -> usize {
        self.fake().wakes() as usize
    }

    /// Archives fake session `id` (a session that ends).
    pub fn fake_archive(&self, id: &str) {
        self.fake().archive(id).unwrap();
    }

    // ---- phase 2 ----

    /// Writes `roster.json` with the role types of the phase 2 drills: `cos`, `am`, `pm`,
    /// `worker`, `researcher`. `worker` reports to `pm`, `pm` to `am`, `am` to `cos`.
    pub fn ledger_roster(&self) {
        let roster = serde_json::json!({
            "roles": {
                "cos": {"kind": "perennial", "parent": null, "may_spawn": ["am"]},
                "am": {"kind": "perennial", "parent": "cos", "may_spawn": ["pm", "researcher"]},
                "pm": {"kind": "perennial", "parent": "am", "may_spawn": ["worker", "researcher"]},
                "worker": {"kind": "ephemeral", "parent": "pm", "may_spawn": [], "provider": "provider-a"},
                "researcher": {"kind": "ephemeral", "parent": "pm", "may_spawn": [], "provider": "provider-a"}
            }
        });
        std::fs::write(
            self.home().join("roster.json"),
            serde_json::to_vec_pretty(&roster).unwrap(),
        )
        .unwrap();
    }

    /// Starts a fake session for `key` and binds it (operator `set`). Returns the session id.
    pub fn bind(&self, key: &str) -> String {
        let sid = self.fake_spawn(&[&format!("role={key}"), "scope=default"]);
        self.ok(&["set", key, &sid, "--name", key, "--desc", "accept test"]);
        sid
    }

    /// `delegate --role <child>` from session `parent_sid`; returns the child session id that the
    /// fake adapter started with label `role=<child>`.
    pub fn delegate(&self, parent_sid: &str, child: &str) -> String {
        let brief = self.file(&format!("brief-{child}.md"), "do the task");
        self.ok_as(
            parent_sid,
            &["delegate", "--role", child, "--payload", &brief],
        );
        let ids = self.sessions(&[&format!("role={child}")]);
        assert_eq!(ids.len(), 1, "one session for {child}: {ids:?}");
        ids[0].clone()
    }

    /// Rows of `messages` for `to_role`.
    pub fn messages_to(&self, to_role: &str) -> Vec<Value> {
        self.sql(&format!(
            "SELECT * FROM messages WHERE to_role = '{to_role}' ORDER BY id"
        ))
    }

    /// Writes an `ask` options file. `options` is a list of `(label, effect, undo)`.
    pub fn options(
        &self,
        name: &str,
        options: &[(&str, &str, Option<&str>)],
        recommended: usize,
    ) -> String {
        let opts: Vec<Value> = options
            .iter()
            .map(|(label, effect, undo)| serde_json::json!({"label": label, "effect": effect, "undo": undo}))
            .collect();
        let doc = serde_json::json!({"options": opts, "recommended": recommended});
        self.file(name, &serde_json::to_string_pretty(&doc).unwrap())
    }
}

/// Each file (recursive) under `dir`.
pub fn files_under(dir: &Path) -> Vec<PathBuf> {
    let mut out = vec![];
    let mut dirs = vec![dir.to_path_buf()];
    while let Some(d) = dirs.pop() {
        for e in std::fs::read_dir(&d).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                dirs.push(p.clone());
            }
            out.push(p);
        }
    }
    out
}
