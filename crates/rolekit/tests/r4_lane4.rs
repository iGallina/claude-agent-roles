//! Round 4, lane 4 (door check and spawn hook): binary and hook tests for F-43 and G-09.
//! Drives the `rolekit` binary on a live temp home (no `--sandbox`) and `hooks/deny-bare-spawn.py`.
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

struct Run {
    code: i32,
    out: String,
    err: String,
}

impl Run {
    fn all(&self) -> String {
        format!(
            "exit {}\n--- stdout\n{}--- stderr\n{}",
            self.code, self.out, self.err
        )
    }
}

struct LiveEnv {
    home: tempfile::TempDir,
    user: tempfile::TempDir,
    cwd: tempfile::TempDir,
}

impl LiveEnv {
    fn new() -> Self {
        let e = Self {
            home: tempfile::tempdir().unwrap(),
            user: tempfile::tempdir().unwrap(),
            cwd: tempfile::tempdir().unwrap(),
        };
        let r = e.run_in(e.cwd.path(), &["init"]);
        assert_eq!(r.code, 0, "live init failed:\n{}", r.all());
        e
    }

    fn run_in(&self, dir: &Path, args: &[&str]) -> Run {
        let o = Command::new(env!("CARGO_BIN_EXE_rolekit"))
            .args(args)
            .current_dir(dir)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", self.user.path())
            .env("ROLEKIT_HOME", self.home.path())
            .env("ROLEKIT_RUNNER", "fake")
            .output()
            .unwrap();
        Run {
            code: o.status.code().unwrap_or(-1),
            out: String::from_utf8_lossy(&o.stdout).into_owned(),
            err: String::from_utf8_lossy(&o.stderr).into_owned(),
        }
    }

    fn check(&self, dir: &Path, cmd: &[&str]) -> Run {
        let mut args = vec!["check"];
        args.extend_from_slice(cmd);
        self.run_in(dir, &args)
    }

    fn git_repo(&self, name: &str, branch: &str) -> PathBuf {
        let dir = self.cwd.path().join(name);
        fs::create_dir_all(&dir).unwrap();
        let git = |args: &[&str]| {
            let o = Command::new("git")
                .args(args)
                .current_dir(&dir)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .output()
                .unwrap();
            assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        };
        git(&["init", "-q", "-b", branch]);
        git(&[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "init",
        ]);
        dir
    }
}

fn run_hook(payload: &Value) -> Run {
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../hooks/deny-bare-spawn.py");
    let o = Command::new("python3")
        .arg("-I")
        .arg(script)
        .arg(payload.to_string())
        .env_clear()
        .output()
        .unwrap();
    Run {
        code: o.status.code().unwrap_or(-1),
        out: String::from_utf8_lossy(&o.stdout).into_owned(),
        err: String::from_utf8_lossy(&o.stderr).into_owned(),
    }
}

#[test]
fn f43_hook_denies_paseo_agent_run_and_import() {
    let denied = [
        r#"paseo agent run "x""#,
        r#"paseo agent --host local run "x""#,
        r#"paseo agent --host=local run "x""#,
        r#"paseo --home /tmp/paseo-home agent --host local --json run "x""#,
        "paseo agent import s1",
        "paseo agent --host local import s1",
        "paseo import s1",
        "paseo --host local import s1",
        r#"env X=1 paseo agent --host local run "x""#,
        r#"cd /tmp && paseo agent import s1"#,
    ];
    for cmd in denied {
        let payload = json!({"tool_name": "Bash", "tool_input": {"command": cmd}});
        let r = run_hook(&payload);
        assert_eq!(r.code, 2, "F-43: hook must deny {cmd:?}:\n{}", r.all());
        assert!(
            r.err.contains("GRD-3") && r.err.contains("rolekit spawn"),
            "F-43: hook refusal must cite GRD-3 and valid command for {cmd:?}:\n{}",
            r.all()
        );
    }

    let allowed = [
        "paseo ls",
        "paseo --host local ls",
        "paseo agent ls",
        "paseo agent --host local ls",
        "paseo agent inspect s1",
        "paseo agent update s1 --label role=task-worker+a",
        "rolekit spawn --role task-worker+a",
    ];
    for cmd in allowed {
        let payload = json!({"tool_name": "Bash", "tool_input": {"command": cmd}});
        let r = run_hook(&payload);
        assert_eq!(
            r.code,
            0,
            "F-43 control: hook must allow {cmd:?}:\n{}",
            r.all()
        );
    }
}

#[test]
fn f43_rolekit_check_denies_paseo_agent_run_and_import() {
    let e = LiveEnv::new();
    let wt = e.git_repo("wt", "feature-x");

    let denied: &[&[&str]] = &[
        &["paseo", "agent", "run", "x"],
        &["paseo", "agent", "--host", "local", "run", "x"],
        &["paseo", "agent", "--host=local", "run", "x"],
        &["paseo", "agent", "import", "s1"],
        &["paseo", "agent", "--host", "local", "import", "s1"],
        &["paseo", "import", "s1"],
        &["paseo", "--host", "local", "import", "s1"],
    ];
    for cmd in denied {
        let r = e.check(&wt, cmd);
        assert_eq!(
            r.code,
            2,
            "F-43: rolekit check must deny {cmd:?}:\n{}",
            r.all()
        );
        assert!(
            r.out.contains("GRD-3") || r.err.contains("GRD-3"),
            "F-43: rolekit check must cite GRD-3 for {cmd:?}:\n{}",
            r.all()
        );
    }
}

#[test]
fn g09_rolekit_check_denies_forced_or_protected_checkout_and_switch() {
    let e = LiveEnv::new();
    let wt = e.git_repo("wt", "feature-x");

    let denied: &[&[&str]] = &[
        &["git", "checkout", "-B", "main"],
        &["git", "checkout", "-Bmain"],
        &["git", "checkout", "-qB", "main"],
        &["git", "checkout", "-B", "refs/heads/main"],
        &["git", "checkout", "-B", "feature-2"],
        &["git", "switch", "-C", "main"],
        &["git", "switch", "-Cmain"],
        &["git", "switch", "-qC", "main"],
        &["git", "switch", "--force-create", "main"],
        &["git", "switch", "--force-create=main"],
        &["git", "switch", "-C", "feature-2"],
        &["git", "checkout", "-b", "main"],
        &["git", "checkout", "-bmain"],
        &["git", "switch", "-c", "main"],
        &["git", "switch", "--create", "main"],
        &["git", "switch", "--create=main"],
        &["git", "checkout", "--orphan", "main"],
        &["git", "switch", "--orphan", "main"],
        &["git", "checkout", "main"],
        &["git", "switch", "main"],
        &["git", "checkout", "-f", "feature-2"],
        &["git", "switch", "--discard-changes", "feature-2"],
        &["git", "-C", ".", "checkout", "-B", "main"],
    ];
    for cmd in denied {
        let r = e.check(&wt, cmd);
        assert_eq!(
            r.code,
            2,
            "G-09: rolekit check must deny {cmd:?}:\n{}",
            r.all()
        );
    }

    let allowed: &[&[&str]] = &[
        &["git", "checkout", "-b", "feature-2"],
        &["git", "checkout", "-b", "feature-2", "main"],
        &["git", "checkout", "-bmy-fix"],
        &["git", "switch", "-c", "feature-2"],
        &["git", "switch", "-c", "feature-2", "main"],
        &["git", "checkout", "feature-2"],
        &["git", "switch", "feature-2"],
        &["git", "checkout", "--", "src/lib.rs"],
        &["git", "checkout", "main", "--", "src/lib.rs"],
    ];
    for cmd in allowed {
        let r = e.check(&wt, cmd);
        assert_eq!(
            r.code,
            0,
            "G-09 control: rolekit check must allow {cmd:?}:\n{}",
            r.all()
        );
    }
}
