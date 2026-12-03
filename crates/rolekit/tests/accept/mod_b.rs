//! Black-box sandbox for the phase 3 and 4 acceptance tests.
mod b_guards;
mod b_lifecycle;
mod b_presets;
mod b_spawn;

use rolekit::runner::{Fake, Runner};
use std::path::PathBuf;
use std::process::{Command, Output};

pub(super) struct Sandbox(tempfile::TempDir);

impl Sandbox {
    pub(super) fn new() -> Self {
        let sandbox = Self(tempfile::tempdir().unwrap());
        sandbox.success(&["init", "--sandbox"]);
        sandbox
    }

    pub(super) fn run(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    pub(super) fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_rolekit"));
        command
            .args(args)
            .current_dir(self.0.path())
            .env_clear()
            .env("HOME", self.0.path())
            .env("ROLEKIT_HOME", self.0.path().join("kit"))
            .env("ROLEKIT_RUNNER", "fake")
            .env("ROLEKIT_NOW", "2026-01-31T12:00:00Z")
            .env("PATH", std::env::var_os("PATH").unwrap_or_default());
        command
    }

    pub(super) fn home(&self) -> PathBuf {
        self.0.path().join("kit")
    }

    pub(super) fn sql(&self, statement: &str) -> String {
        let output = Command::new("sqlite3")
            .arg("-batch")
            .arg(self.home().join("rolekit.db"))
            .arg(statement)
            .output()
            .unwrap();
        assert!(output.status.success(), "{statement}: {output:?}");
        String::from_utf8(output.stdout)
            .unwrap()
            .trim_end()
            .to_owned()
    }

    pub(super) fn bind(&self, role: &str, parent: &str) -> String {
        let id = Fake::persisted(&self.home())
            .unwrap()
            .spawn(&[format!("role={role}")])
            .unwrap();
        self.sql(&format!("INSERT INTO leases(role_key,generation,state,holder_session_id,spawned_by_role,reply_to_role,scope,updated_at)
            VALUES('{role}',1,'active','{id}','{parent}','{parent}','sandbox','2026-01-31T12:00:00Z')"));
        id
    }

    pub(super) fn success(&self, args: &[&str]) -> String {
        let output = self.run(args);
        assert!(output.status.success(), "{args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap()
    }
}

pub(super) fn drill(name: &str) -> String {
    Sandbox::new().success(&["drill", name])
}
