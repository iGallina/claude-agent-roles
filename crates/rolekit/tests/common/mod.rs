//! Shared helper: a sandbox home made by `rolekit init --sandbox`, and a process runner with a fixed clock.
#![allow(dead_code)]
use std::path::Path;
use std::process::Command;

pub const T0: &str = "2026-01-31T12:00:00Z";

pub struct Run {
    pub code: i32,
    pub out: String,
    pub err: String,
}

impl Run {
    pub fn lines(&self) -> Vec<&str> {
        self.out.lines().collect()
    }
}

pub struct Box_ {
    pub home: tempfile::TempDir,
    pub user: tempfile::TempDir,
    /// `XDG_CONFIG_HOME`: holds the operator token file (F-01).
    pub cfg: tempfile::TempDir,
}

impl Box_ {
    /// A home that `rolekit init --sandbox` made.
    pub fn sandbox() -> Box_ {
        let b = Box_::bare();
        assert_eq!(b.run(&["init", "--sandbox"]).code, 0);
        b
    }
    /// An empty home: no `init` yet.
    pub fn bare() -> Box_ {
        Box_ {
            home: tempfile::tempdir().unwrap(),
            user: tempfile::tempdir().unwrap(),
            cfg: tempfile::tempdir().unwrap(),
        }
    }
    pub fn path(&self) -> &Path {
        self.home.path()
    }
    pub fn run_at(&self, now: &str, args: &[&str], env: &[(&str, &str)]) -> Run {
        let mut c = Command::new(env!("CARGO_BIN_EXE_rolekit"));
        c.args(args)
            .env_clear()
            .env("HOME", self.user.path())
            .env("XDG_CONFIG_HOME", self.cfg.path())
            .env("ROLEKIT_HOME", self.home.path())
            .env("ROLEKIT_NOW", now);
        for (k, v) in env {
            c.env(k, v);
        }
        let o = c.output().unwrap();
        // D8: a live home needs the operator token that `operator init` made for it: make it
        // right after the `init` of a live home (the operator's account, outside the home).
        if args == ["init"] && o.status.success() && !self.path().join(".sandbox").exists() {
            let tok = self.cfg.path().join("rolekit").join("operator-token");
            if !tok.exists() {
                let i = Command::new(env!("CARGO_BIN_EXE_rolekit"))
                    .args(["operator", "init"])
                    .env_clear()
                    .env("HOME", self.user.path())
                    .env("XDG_CONFIG_HOME", self.cfg.path())
                    .env("ROLEKIT_HOME", self.home.path())
                    .output()
                    .unwrap();
                assert!(i.status.success(), "operator init failed");
            }
        }
        Run {
            code: o.status.code().unwrap(),
            out: String::from_utf8_lossy(&o.stdout).into_owned(),
            err: String::from_utf8_lossy(&o.stderr).into_owned(),
        }
    }
    pub fn run(&self, args: &[&str]) -> Run {
        self.run_at(T0, args, &[])
    }
    pub fn db(&self) -> rusqlite::Connection {
        rusqlite::Connection::open(self.path().join("rolekit.db")).unwrap()
    }
    /// One column of one monitor row, as text (`NULL` for null).
    pub fn col(&self, name: &str, col: &str) -> String {
        self.db()
            .query_row(
                &format!("SELECT COALESCE(CAST({col} AS TEXT),'NULL') FROM monitors WHERE name=?1"),
                [name],
                |r| r.get(0),
            )
            .unwrap()
    }
    pub fn event_kinds(&self) -> Vec<String> {
        let db = self.db();
        let mut st = db.prepare("SELECT kind FROM events ORDER BY id").unwrap();
        st.query_map([], |r| r.get(0))
            .unwrap()
            .map(|r| r.unwrap())
            .collect()
    }
}

/// `T0` plus `secs`, as RFC 3339.
pub fn at(secs: i64) -> String {
    rolekit::clock::rfc3339(rolekit::clock::parse_rfc3339(T0).unwrap() + secs)
}
