//! #35: a bad `spawn command` setting stops a spawn only; `doctor` names it.
mod common;
use common::{Box_, Run, T0};
use rolekit::runner::{Fake, Runner};
use std::os::unix::fs::PermissionsExt;

/// A sandbox home with a stand-in `paseo` that lists no agent.
fn home() -> (Box_, String) {
    let b = Box_::sandbox();
    let bin = b.path().join("paseo-stand-in");
    std::fs::write(
        &bin,
        "#!/bin/sh\ncase \"$1\" in\n--version) echo 0.22.2;;\nls) echo '[]';;\n*) echo '{}';;\nesac\n",
    )
    .unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    let bin = bin.to_str().unwrap().to_string();
    (b, bin)
}

fn run(b: &Box_, paseo: &str, bad: (&str, &str), args: &[&str]) -> Run {
    b.run_at(
        T0,
        args,
        &[
            ("ROLEKIT_RUNNER", "paseo"),
            ("ROLEKIT_PASEO_BIN", paseo),
            bad,
        ],
    )
}

const BAD: [(&str, &str); 2] = [
    ("ROLEKIT_SPAWN_COMMAND", "wrap run"),
    ("ROLEKIT_SPAWN_TIMEOUT_SECS", "soon"),
];

#[test]
fn a_bad_setting_does_not_stop_the_verbs_that_start_no_session() {
    for bad in BAD {
        let (b, paseo) = home();
        for verb in ["tick", "deliver"] {
            let r = run(&b, &paseo, bad, &[verb]);
            assert_eq!(r.code, 0, "{bad:?} {verb}: {}{}", r.out, r.err);
        }
        let r = run(&b, &paseo, bad, &["doctor"]);
        assert_eq!(r.code, 0, "{}{}", r.out, r.err);
        assert!(r.out.contains(bad.0), "{}", r.out);
    }
}

#[test]
fn a_bad_setting_refuses_a_spawn_and_starts_nothing() {
    for bad in BAD {
        let (b, paseo) = home();
        let r = b.run(&[
            "pool",
            "upsert",
            "default",
            "--provider",
            "default",
            "--scope",
            "default",
            "--allowed-scopes",
            "default",
            "--wip-limit",
            "2",
        ]);
        assert_eq!(r.code, 0, "{}", r.err);
        let r = run(&b, &paseo, bad, &["spawn", "--role", "task-worker+x"]);
        assert_ne!(r.code, 0, "{}", r.out);
        assert!(r.err.contains(bad.0), "{}", r.err);
    }
}

#[test]
fn a_bad_setting_does_not_stop_a_report() {
    let (b, paseo) = home();
    let sid = Fake::persisted(b.path())
        .unwrap()
        .spawn(&["role=task-worker+x".into()])
        .unwrap();
    let r = b.run(&[
        "set",
        "task-worker+x",
        &sid,
        "--name",
        "w",
        "--desc",
        "d",
        "--parent",
        "owner-desk",
    ]);
    assert_eq!(r.code, 0, "{}", r.err);
    let payload = b.path().join("report.md");
    std::fs::write(&payload, "done").unwrap();
    let r = b.run_at(
        T0,
        &[
            "report",
            "--status",
            "DONE",
            "--payload",
            payload.to_str().unwrap(),
        ],
        &[
            ("ROLEKIT_RUNNER", "paseo"),
            ("ROLEKIT_PASEO_BIN", &paseo),
            ("ROLEKIT_SESSION", &sid),
            BAD[0],
        ],
    );
    assert_eq!(r.code, 0, "{}{}", r.out, r.err);
}

/// The brief cannot be sent and the new session cannot be archived: the refusal names it.
#[test]
fn a_cleanup_after_a_failed_brief_that_fails_is_reported() {
    let (b, paseo) = home();
    std::fs::write(
        &paseo,
        "#!/bin/sh\ncase \"$1\" in\n--version) echo 0.22.2;;\nls) echo '[]';;\nrun) echo agent-1;;\n\
         send) echo 'send refused' >&2; exit 1;;\narchive) echo 'daemon gone' >&2; exit 1;;\n\
         *) echo '{}';;\nesac\n",
    )
    .unwrap();
    let r = b.run(&[
        "pool",
        "upsert",
        "default",
        "--provider",
        "default",
        "--scope",
        "default",
        "--allowed-scopes",
        "default",
        "--wip-limit",
        "2",
    ]);
    assert_eq!(r.code, 0, "{}", r.err);
    let r = b.run_at(
        T0,
        &["spawn", "--role", "task-worker+x"],
        &[("ROLEKIT_RUNNER", "paseo"), ("ROLEKIT_PASEO_BIN", &paseo)],
    );
    assert_ne!(r.code, 0, "{}", r.out);
    assert!(r.err.contains("send refused"), "{}", r.err);
    assert!(r.err.contains("is still live"), "{}", r.err);
    assert!(r.err.contains("daemon gone"), "{}", r.err);
}
