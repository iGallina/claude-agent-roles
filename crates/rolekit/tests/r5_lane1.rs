//! Round 5, lane 1 (operator proof and the central gate). Each gate test drives the `rolekit`
//! binary on a LIVE home (no `--sandbox`): the sandbox returns Ok before the check. Offline:
//! temp home, the fake adapter, an injected clock.
use rolekit::runner::{Fake, Runner};
use std::path::{Path, PathBuf};
use std::process::Command;

const T0: &str = "2026-01-31T12:00:00Z";

struct Out {
    code: i32,
    out: String,
    err: String,
}

impl Out {
    fn all(&self) -> String {
        format!(
            "exit {}\n--- stdout\n{}--- stderr\n{}",
            self.code, self.out, self.err
        )
    }
}

struct Home {
    home: tempfile::TempDir,
    user: tempfile::TempDir,
    cfg: tempfile::TempDir,
    cwd: tempfile::TempDir,
}

impl Home {
    fn bare() -> Home {
        Home {
            home: tempfile::tempdir().unwrap(),
            user: tempfile::tempdir().unwrap(),
            cfg: tempfile::tempdir().unwrap(),
            cwd: tempfile::tempdir().unwrap(),
        }
    }

    fn init_live() -> Home {
        let h = Home::bare();
        assert_eq!(h.run(&["init"], &[]).code, 0);
        h
    }

    fn init_sandbox() -> Home {
        let h = Home::bare();
        assert_eq!(h.run(&["init", "--sandbox"], &[]).code, 0);
        h
    }

    fn path(&self) -> &Path {
        self.home.path()
    }

    /// The default token path under the test `XDG_CONFIG_HOME`.
    fn token(&self) -> PathBuf {
        self.cfg.path().join("rolekit").join("operator-token")
    }

    fn db(&self) -> rusqlite::Connection {
        rusqlite::Connection::open(self.path().join("rolekit.db")).unwrap()
    }

    fn run(&self, args: &[&str], env: &[(&str, &str)]) -> Out {
        self.run_in(self.cwd.path(), args, env)
    }

    fn run_in(&self, dir: &Path, args: &[&str], env: &[(&str, &str)]) -> Out {
        let mut c = Command::new(env!("CARGO_BIN_EXE_rolekit"));
        c.args(args)
            .current_dir(dir)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", self.user.path())
            .env("XDG_CONFIG_HOME", self.cfg.path())
            .env("ROLEKIT_HOME", self.path())
            .env("ROLEKIT_RUNNER", "fake")
            .env("ROLEKIT_NOW", T0);
        for (k, v) in env {
            c.env(k, v);
        }
        let o = c.output().unwrap();
        Out {
            code: o.status.code().unwrap_or(-1),
            out: String::from_utf8_lossy(&o.stdout).into_owned(),
            err: String::from_utf8_lossy(&o.stderr).into_owned(),
        }
    }

    fn operator_init(&self) -> Out {
        self.run(&["operator", "init"], &[])
    }

    /// A roster with one perennial `pm` and one ephemeral `worker`.
    fn write_roster(&self) {
        let roster = serde_json::json!({
            "roles": {
                "pm": {"kind": "perennial", "parent": null, "may_spawn": ["worker"]},
                "worker": {"kind": "ephemeral", "parent": "pm", "may_spawn": [], "provider": "provider-a"}
            }
        });
        std::fs::write(
            self.path().join("roster.json"),
            serde_json::to_vec_pretty(&roster).unwrap(),
        )
        .unwrap();
    }

    fn refused(&self) -> i64 {
        self.db()
            .query_row(
                "SELECT count(*) FROM events WHERE kind = 'refused'",
                [],
                |r| r.get(0),
            )
            .unwrap()
    }

    fn events(&self) -> i64 {
        self.db()
            .query_row("SELECT count(*) FROM events", [], |r| r.get(0))
            .unwrap()
    }

    fn spawn_and_bind(&self, key: &str) -> String {
        let fake = Fake::persisted(self.path()).unwrap();
        let sid = fake
            .spawn(&[format!("role={key}"), "scope=default".to_string()])
            .unwrap();
        let r = self.run(
            &["set", key, &sid, "--name", key, "--desc", "r5 lane 1"],
            &[],
        );
        assert_eq!(r.code, 0, "set {key}\n{}", r.all());
        sid
    }
}

/// A live home with a retired lease and no token file. `unset`, `""`, `" "`, `bogus` and the
/// retired id all reach a live home with no operator proof.
fn live_with_retired() -> (Home, String) {
    let h = Home::init_live();
    h.write_roster();
    assert_eq!(h.operator_init().code, 0);
    let sid = h.spawn_and_bind("pm+x");
    let r = h.run(&["retire", "pm+x"], &[]);
    assert_eq!(r.code, 0, "retire\n{}", r.all());
    std::fs::remove_file(h.token()).unwrap();
    (h, sid)
}

/// H-02, H-03: the central gate. Every command outside the closed list refuses each session
/// shape on a live home with no operator proof.
#[test]
fn h02_h03_gate_matrix_refuses_every_session_shape_on_a_live_home() {
    let (h, retired) = live_with_retired();
    let commands: Vec<Vec<&str>> = vec![
        vec!["status"],
        vec!["list"],
        vec!["whoami"],
        vec!["pending"],
        vec!["pool", "list"],
        vec!["resolve", "pm+x"],
        vec!["set", "pm+x", &retired, "--name", "n", "--desc", "d"],
        vec!["retire", "pm+x"],
        vec!["sweep"],
        vec!["rotate", "--role", "pm+x"],
        vec!["archive", "--role", "pm+x"],
        vec!["approval", "record", "--key", "k", "--origin", "o"],
        vec!["outward", "approve", "--id", "1"],
        vec![
            "monitor",
            "register",
            "m",
            "--scope",
            "s",
            "--interval",
            "60",
            "--late-after",
            "10",
        ],
        vec!["desk", "view", "--scope", "s"],
        vec!["desk", "close", "--key", "DESK-9", "--outcome", "x"],
        vec!["spawn", "--role", "worker+x", "--scope", "s"],
        vec!["guard", "deploy", "prod"],
        vec!["report", "--status", "DONE", "--payload", "p.md"],
    ];
    let shapes: Vec<Option<&str>> = vec![None, Some(""), Some(" "), Some("bogus-session")];
    for args in &commands {
        for shape in &shapes {
            let env: Vec<(&str, &str)> = shape
                .map(|s| vec![("ROLEKIT_SESSION", s)])
                .unwrap_or_default();
            let r = h.run(args, &env);
            assert_eq!(r.code, 2, "{args:?} session={shape:?}\n{}", r.all());
        }
        let r = h.run(args, &[("ROLEKIT_SESSION", &retired)]);
        assert_eq!(r.code, 2, "{args:?} retired session\n{}", r.all());
    }
}

/// H-01 (D12): a token on record is never replaced; only the current token proves the caller.
#[test]
fn h01_operator_init_refuses_to_replace_a_token_on_record() {
    let h = Home::init_live();
    assert_eq!(h.operator_init().code, 0);
    let token_a = h.token();
    let hash_a: String = h
        .db()
        .query_row(
            "SELECT token_sha256 FROM operator_proof WHERE id = 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let token_b = h.user.path().join("token-b");
    let env = [("ROLEKIT_OPERATOR_TOKEN_FILE", token_b.to_str().unwrap())];
    let r = h.run(&["operator", "init"], &env);
    assert_eq!(r.code, 2, "{}", r.all());
    assert!(r.err.contains("GEN-6"), "{}", r.all());
    assert!(!token_b.exists(), "the new token file was written");
    let hash_after: String = h
        .db()
        .query_row(
            "SELECT token_sha256 FROM operator_proof WHERE id = 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(hash_after, hash_a, "the stored hash changed");
    // Token A still proves the operator.
    let env_a = [("ROLEKIT_OPERATOR_TOKEN_FILE", token_a.to_str().unwrap())];
    let r = h.run(&["sweep"], &env_a);
    assert_eq!(
        r.code,
        0,
        "token A no longer proves the operator\n{}",
        r.all()
    );
}

/// H-04: a relative token path is anchored to the current directory; a `..` after a link cannot
/// escape the home.
#[test]
fn h04_relative_and_link_parent_token_paths_stay_inside_the_home() {
    // Run from inside the home with a relative token path.
    let h = Home::init_live();
    let r = h.run_in(
        h.path(),
        &["operator", "init"],
        &[("ROLEKIT_OPERATOR_TOKEN_FILE", "tok")],
    );
    assert_eq!(r.code, 2, "{}", r.all());
    assert!(
        !h.path().join("tok").exists(),
        "the token was written in the home"
    );

    // `<out>/link/../tok`, with `link` pointing at `<home>/sub`, resolves to `<home>/tok`.
    let h = Home::init_live();
    let out = h.cwd.path().join("out");
    std::fs::create_dir_all(h.path().join("sub")).unwrap();
    std::fs::create_dir_all(&out).unwrap();
    std::os::unix::fs::symlink(h.path().join("sub"), out.join("link")).unwrap();
    let tok = out.join("link").join("..").join("tok");
    let r = h.run(
        &["operator", "init"],
        &[("ROLEKIT_OPERATOR_TOKEN_FILE", tok.to_str().unwrap())],
    );
    assert_eq!(r.code, 2, "{}", r.all());
    assert!(
        !h.path().join("tok").exists(),
        "the token was written in the home"
    );
    assert!(
        !out.join("tok").exists(),
        "the token was written outside the home"
    );
}

/// H-08 (STO-3): the writer in `main` covers an exit 2 that a handler returns as `Ok(2)`.
#[test]
fn h08_ok_2_sites_add_one_refused_row_and_check_stays_pure() {
    let h = Home::init_sandbox();
    h.write_roster();
    let worker = h.spawn_and_bind("worker+build");

    let before = h.refused();
    let r = h.run(
        &["desk", "close", "--key", "DESK-999", "--outcome", "x"],
        &[],
    );
    assert_eq!(r.code, 2, "{}", r.all());
    assert_eq!(h.refused() - before, 1, "desk close\n{}", r.all());

    let r = h.run(
        &["guard", "deploy", "prod"],
        &[("ROLEKIT_SESSION", &worker)],
    );
    assert_eq!(r.code, 2, "{}", r.all());
    let before = h.refused();
    let r = h.run(
        &["guard", "deploy", "prod"],
        &[("ROLEKIT_SESSION", &worker)],
    );
    assert_eq!(r.code, 2, "{}", r.all());
    assert_eq!(h.refused() - before, 1, "second guard\n{}", r.all());

    // GRD-1: `check` is pure, even when it denies.
    let before = h.refused();
    let r = h.run(&["check", "deploy", "prod"], &[]);
    assert_eq!(r.code, 2, "{}", r.all());
    assert_eq!(h.refused() - before, 0, "check wrote a row\n{}", r.all());
}

/// H-09 (STO-3, GEN-5, STO-2): `operator init` stamps the CLI clock and appends an audit row.
#[test]
fn h09_operator_init_uses_the_cli_clock_and_writes_an_event_with_a_scope() {
    let h = Home::init_sandbox();
    let before = h.events();
    let r = h.operator_init();
    assert_eq!(r.code, 0, "{}", r.all());
    let set_at: String = h
        .db()
        .query_row("SELECT set_at FROM operator_proof WHERE id = 1", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(set_at, T0, "set_at is not the injected clock");
    assert_eq!(h.events() - before, 1, "no audit row\n{}", r.all());
    let scope: String = h
        .db()
        .query_row(
            "SELECT scope FROM events ORDER BY id DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(scope, "default");
}

/// H-17: `preset` is the alias of `presets`, also in the exempt lists.
#[test]
fn h17_preset_alias_matches_presets_on_a_live_home_without_a_token() {
    let a = Home::init_live();
    let b = Home::init_live();
    let plural = a.run(&["presets", "generate", "--json"], &[]);
    let singular = b.run(&["preset", "generate", "--json"], &[]);
    assert_eq!(singular.code, plural.code, "{}", singular.all());
    assert_ne!(singular.code, 2, "{}", singular.all());
}

#[test]
fn h01_operator_init_still_refuses_a_second_init_on_the_same_file() {
    // The existing contract (r2_lane8): the file is never overwritten, even when it is the
    // current token on record.
    let h = Home::init_live();
    assert_eq!(h.operator_init().code, 0);
    let r = h.operator_init();
    assert_eq!(r.code, 2, "{}", r.all());
    assert!(r.err.contains("GEN-6"), "{}", r.all());
}
