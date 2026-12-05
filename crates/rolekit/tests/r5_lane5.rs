//! Council round 5, lane 5 (binary): H-12 `rolekit check` on a feature branch, H-16
//! `hooks/check-turn-end.py` transcript fallback, and H-20 `build --roster` provider/model
//! validation. Drives the `rolekit` binary.
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

struct LiveEnv {
    home: tempfile::TempDir,
    user: tempfile::TempDir,
    cfg: tempfile::TempDir,
    cwd: tempfile::TempDir,
}

impl LiveEnv {
    fn new() -> Self {
        let e = Self {
            home: tempfile::tempdir().unwrap(),
            user: tempfile::tempdir().unwrap(),
            cfg: tempfile::tempdir().unwrap(),
            cwd: tempfile::tempdir().unwrap(),
        };
        let r = e.run_in(e.cwd.path(), &["init"]);
        assert_eq!(r.0, 0, "live init failed:\n{}{}", r.1, r.2);
        e
    }

    fn run_in(&self, dir: &Path, args: &[&str]) -> (i32, String, String) {
        let o = Command::new(env!("CARGO_BIN_EXE_rolekit"))
            .args(args)
            .current_dir(dir)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", self.user.path())
            .env("XDG_CONFIG_HOME", self.cfg.path())
            .env("ROLEKIT_HOME", self.home.path())
            .env("ROLEKIT_RUNNER", "fake")
            .env("ROLEKIT_NOW", "2026-01-15T12:00:00Z")
            .output()
            .unwrap();
        (
            o.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&o.stdout).into_owned(),
            String::from_utf8_lossy(&o.stderr).into_owned(),
        )
    }

    fn check(&self, dir: &Path, cmd: &[&str]) -> (i32, String, String) {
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

#[test]
fn h12_rolekit_check_denies_protected_tracking_and_branch_forms() {
    let e = LiveEnv::new();
    let wt = e.git_repo("wt", "feature-x");

    let denied: &[&[&str]] = &[
        &["git", "checkout", "--track", "origin/main"],
        &["git", "checkout", "-t", "origin/main"],
        &["git", "switch", "--track", "origin/main"],
        &["git", "switch", "--", "main"],
        &["git", "branch", "-m", "main", "old"],
        &["git", "branch", "-C", "feature", "main"],
    ];
    for cmd in denied {
        let (code, out, err) = e.check(&wt, cmd);
        assert_eq!(
            code, 2,
            "H-12: rolekit check must deny {cmd:?}:\n{out}\n{err}"
        );
    }

    let allowed: &[&[&str]] = &[
        &["git", "checkout", "--track", "origin/feature-2"],
        &["git", "branch", "-m", "feature-1", "feature-2"],
    ];
    for cmd in allowed {
        let (code, out, err) = e.check(&wt, cmd);
        assert_eq!(
            code, 0,
            "H-12 control: rolekit check must allow {cmd:?}:\n{out}\n{err}"
        );
    }
}

#[test]
fn h20_build_roster_validates_model_with_explicit_claude_provider() {
    let tmp = tempfile::tempdir().unwrap();
    let preset = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../presets/solo.json");
    let mut solo: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(preset).unwrap()).unwrap();
    solo["roles"]["task-worker"]["provider"] = serde_json::json!("claude");
    solo["roles"]["task-worker"]["model"] = serde_json::json!("gpt-invalid");

    let roster_path = tmp.path().join("custom.json");
    fs::write(&roster_path, serde_json::to_string_pretty(&solo).unwrap()).unwrap();
    let out_dir = tmp.path().join("out");

    let res = Command::new(env!("CARGO_BIN_EXE_rolekit"))
        .args([
            "build",
            "--roster",
            roster_path.to_str().unwrap(),
            "--out",
            out_dir.to_str().unwrap(),
        ])
        .current_dir(tmp.path())
        .env_remove("ROLEKIT_HOME")
        .output()
        .expect("run rolekit build --roster");
    let code = res.status.code().unwrap_or(-1);
    let stdout = String::from_utf8_lossy(&res.stdout);
    let stderr = String::from_utf8_lossy(&res.stderr);
    assert_eq!(
        code, 1,
        "H-20: explicit claude provider with an invalid model must exit with the drift code:\n{stdout}\n{stderr}"
    );
    let written = fs::read_dir(&out_dir)
        .map(|mut it| it.next().is_some())
        .unwrap_or(false);
    assert!(
        !written,
        "H-20: a refused roster must write no file in {}",
        out_dir.display()
    );
}

#[test]
fn h16_turn_end_hook_empty_message_falls_through_to_transcript_on_live_home() {
    let e = LiveEnv::new();
    let op = e.run_in(e.cwd.path(), &["operator", "init"]);
    assert_eq!(op.0, 0, "operator init failed:\n{}{}", op.1, op.2);
    let pool = e.run_in(
        e.cwd.path(),
        &[
            "pool",
            "upsert",
            "default",
            "--provider",
            "default",
            "--scope",
            "default",
            "--wip-limit",
            "2",
        ],
    );
    assert_eq!(pool.0, 0, "pool upsert failed:\n{}{}", pool.1, pool.2);
    let sp = e.run_in(e.cwd.path(), &["spawn", "--role", "task-worker+x"]);
    assert_eq!(sp.0, 0, "spawn failed:\n{}{}", sp.1, sp.2);

    let conn = rusqlite::Connection::open(e.home.path().join("rolekit.db")).unwrap();
    let sid: String = conn
        .query_row(
            "SELECT holder_session_id FROM leases WHERE role_key='task-worker+x' AND state='active'",
            [],
            |r| r.get(0),
        )
        .unwrap();

    let transcript = e.cwd.path().join("transcript.jsonl");
    fs::write(
        &transcript,
        format!(
            "{}\n",
            serde_json::json!({"role": "assistant", "text": "Should we deploy now?"})
        ),
    )
    .unwrap();

    let hook = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../hooks/check-turn-end.py");
    let payload = serde_json::json!({
        "last_assistant_message": "",
        "transcript_path": transcript.to_str().unwrap(),
    })
    .to_string();

    let out = Command::new("python3")
        .arg(&hook)
        .arg(&payload)
        .env_clear()
        .env("HOME", e.user.path())
        .env("XDG_CONFIG_HOME", e.cfg.path())
        .env("ROLEKIT_HOME", e.home.path())
        .env("ROLEKIT_NOW", "2026-01-15T12:00:00Z")
        .env("ROLEKIT_SESSION", &sid)
        .env("ROLEKIT_BIN", env!("CARGO_BIN_EXE_rolekit"))
        .output()
        .expect("run hooks/check-turn-end.py");
    let code = out.status.code().unwrap_or(-1);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        code, 2,
        "H-16: empty last_assistant_message must fall through to transcript and exit 2:\nstdout={stdout}\nstderr={stderr}"
    );
    assert!(
        stdout.contains("DSK-26") || stderr.contains("DSK-26"),
        "H-16: refusal must name DSK-26:\nstdout={stdout}\nstderr={stderr}"
    );
}
