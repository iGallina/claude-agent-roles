//! Held-role alarms through both scheduled commands, with a substitute Paseo CLI.
mod common;

use common::{Box_, at};
use rolekit::runner::{Fake, Runner};
use std::fs;
use std::os::unix::fs::PermissionsExt;

const ROLE: &str = "owner-desk";

#[test]
fn a_held_role_with_queued_rows_raises_one_alarm_across_both_jobs() {
    for (first, second) in [("tick", "deliver"), ("deliver", "tick")] {
        let b = Box_::sandbox();
        let session = Fake::persisted(b.path()).unwrap().spawn(&[]).unwrap();
        let bind = b.run(&[
            "set", ROLE, &session, "--name", "Example", "--desc", "Example",
        ]);
        assert_eq!(bind.code, 0, "{}", bind.err);
        let payload = b.path().join("note.md");
        fs::write(&payload, "Inspect the example.").unwrap();
        for _ in 0..2 {
            let send = b.run(&[
                "send",
                "--to-role",
                ROLE,
                "--payload",
                payload.to_str().unwrap(),
            ]);
            assert_eq!(send.code, 0, "{}", send.err);
        }
        let paseo = b.path().join("paseo-stub");
        fs::write(
            &paseo,
            format!(
                r#"#!/bin/sh
case "$1" in
    --version) echo 0.22.2 ;;
    ls) echo '[{{"id":"{session}","status":"error"}}]' ;;
    inspect) echo '{{"Status":"error","Archived":false}}' ;;
    permit|logs) echo '[]' ;;
    send) echo 'unexpected send to a held role' >&2; exit 1 ;;
    *) exit 2 ;;
esac
"#,
            ),
        )
        .unwrap();
        fs::set_permissions(&paseo, fs::Permissions::from_mode(0o700)).unwrap();
        let run = |seconds, verb| {
            let r = b.run_at(
                &at(seconds),
                &[verb],
                &[
                    ("ROLEKIT_RUNNER", "paseo"),
                    ("ROLEKIT_PASEO_BIN", paseo.to_str().unwrap()),
                ],
            );
            assert_eq!(r.code, 0, "{verb}: {}{}", r.out, r.err);
            if verb == "deliver" {
                assert!(r.out.contains("delivered 0"), "{}", r.out);
            }
            r.out
        };
        // Observe the failed turn before the 60-minute ceiling, then run both jobs for two hours.
        let early = run(0, "deliver");
        assert!(!early.contains("ALARM hold-ceiling"), "{early}");
        let output = [
            run(3600, first),
            run(3600, second),
            run(7200, second),
            run(7200, first),
        ]
        .concat();
        let alarms: Vec<_> = output
            .lines()
            .filter(|line| {
                line.starts_with("ALARM owner-desk held (")
                    || *line == "ALARM hold-ceiling owner-desk"
            })
            .collect();
        assert_eq!(alarms.len(), 1, "{first} followed by {second}: {output}");
    }
}
