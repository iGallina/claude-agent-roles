//! Lane 2 council-fix tests for `rolekit-door`: F-38, F-47, F-50, F-52, F-53.
use rolekit_door::{check, CheckResult, Door, DoorContext, DoorTable, Origin};

/// F-38: every listed bypass on `rolekit_door::check` MUST return Deny.
#[test]
fn f38_door_check_denies_all_listed_bypasses() {
    let cases: &[(&str, &[&str])] = &[
        ("find", &[".", "-delete"]),
        ("find", &[".", "-exec", "rm", "-rf", "{}", ";"]),
        ("rg", &["--pre", "sh", "x"]),
        ("rg", &["--pre=sh", "x"]),
        ("git", &["push", "origin", "HEAD"]),
        ("git", &["push", "origin", "@"]),
        ("git", &["push", "origin", "heads/main"]),
        ("git", &["push", "origin", "feature:main"]),
        ("git", &["push", "--force-with-lease", "origin", "feature"]),
        ("git", &["branch", "-d", "-f", "x"]),
        ("git", &["branch", "-df", "x"]),
        ("git", &["diff", "--output=F"]),
        ("git", &["diff", "--output", "F"]),
        ("gh", &["pr", "create", "--draft", "--draft=false"]),
        ("worktree-write", &[]),
        ("worktree-write", &["src/a.rs"]),
        ("push-unprotected", &[]),
    ];
    for &(verb, args) in cases {
        let res = check(verb, args);
        assert!(
            matches!(res, CheckResult::Deny { .. }),
            "F-38: expected Deny for {verb} {args:?}, got {res:?}"
        );
    }
}

/// F-50: non-ASCII timestamp must return Err, never panic.
#[test]
fn f50_non_ascii_timestamp_returns_err_without_panic() {
    let err = Origin::new("owner", "2026-01-31T12:00:0é", "go", "src://1");
    assert!(err.is_err(), "expected Err for non-ASCII timestamp");
    let ctx = DoorContext {
        sandbox: Some(rolekit_door::Sandbox::Branch),
        hint: None,
    };
    let err2 = rolekit_door::build_decided("push-unprotected", &ctx, "2026-01-31T12:00:0é");
    assert!(err2.is_err(), "expected Err in build_decided for non-ASCII");
}

/// F-52: every two-way undo template parses as a real command that exists (no `--session`, no `unarchive`).
#[test]
fn f52_every_two_way_undo_template_is_a_valid_command() {
    let valid_rolekit_subs = [
        "archive", "rotate", "spawn", "report", "ask", "answer", "escalate", "delegate", "pending",
        "ack", "send", "deliver", "status", "decided", "approval", "door", "beat", "tick",
        "monitor", "pool", "check", "guard", "presets", "doctor", "list", "set", "retire",
        "resolve", "whoami", "sweep", "build", "desk", "outward", "triage",
    ];
    let valid_bins = ["rolekit", "git", "gh", "rm", "true"];
    let table = DoorTable::default_table();
    for row in table.rows() {
        if row.door != Door::TwoWay {
            continue;
        }
        assert!(
            !row.undo.contains("--session"),
            "F-52: undo for {} must not use --session: {:?}",
            row.kind,
            row.undo
        );
        assert!(
            !row.undo.contains("unarchive"),
            "F-52: undo for {} must not use nonexistent unarchive: {:?}",
            row.kind,
            row.undo
        );
        // Split chained commands (`&&` / `||`) and verify each segment starts with a known command.
        for seg in row.undo.split("&&").flat_map(|s| s.split("||")) {
            let tokens: Vec<&str> = seg.split_whitespace().collect();
            assert!(
                !tokens.is_empty(),
                "F-52: empty command segment in undo for {}: {:?}",
                row.kind,
                row.undo
            );
            let bin = tokens[0];
            assert!(
                valid_bins.contains(&bin),
                "F-52: undo for {} starts with non-command {bin:?}: {:?}",
                row.kind,
                row.undo
            );
            if bin == "rolekit" {
                let sub = tokens.get(1).copied().unwrap_or("");
                assert!(
                    valid_rolekit_subs.contains(&sub),
                    "F-52: undo for {} uses nonexistent rolekit subcommand {sub:?}: {:?}",
                    row.kind,
                    row.undo
                );
                if sub == "archive" {
                    assert!(
                        tokens.contains(&"--role"),
                        "F-52: rolekit archive undo for {} must use --role: {:?}",
                        row.kind,
                        row.undo
                    );
                }
            }
        }
    }
}

/// F-53: shell glob/expansion metacharacters (`~ * ? # ! { } [ ]`) must be quoted in Deny output.
#[test]
fn f53_format_arg_quotes_tilde_and_shell_globs() {
    assert_eq!(
        check("rm", &["-rf", "~"]),
        CheckResult::Deny {
            command: "rm -rf '~'".to_string()
        }
    );
    for meta in ["*", "?", "#comment", "!bang", "{a,b}", "[0-9]"] {
        match check("rm", &["-rf", meta]) {
            CheckResult::Deny { command } => {
                assert!(
                    command.ends_with(&format!("'{meta}'")),
                    "F-53: expected {meta:?} quoted in {command:?}"
                );
            }
            CheckResult::Allow => panic!("rm must be denied"),
        }
    }
}

/// F-47 (door crate part): `DoorTable` rows drive `DoorTable::door`, and a modified row changes it.
#[test]
fn f47_modified_door_table_changes_classification() {
    let modified = rolekit_door::DEFAULT_DOOR_TABLE_JSON.replacen(
        "\"kind\": \"worktree-write\",\n    \"effector\": \"worktree-write\",\n    \"door\": \"two-way\",",
        "\"kind\": \"worktree-write\",\n    \"effector\": \"worktree-write\",\n    \"door\": \"one-way\",",
        1,
    );
    let table = DoorTable::from_json(&modified).expect("parse modified table");
    let ctx = DoorContext {
        sandbox: Some(rolekit_door::Sandbox::Worktree),
        hint: None,
    };
    assert_eq!(table.door("worktree-write", &ctx), Door::OneWay);
}

/// F-43: `is_bare_create_command` detects `paseo agent run`, `paseo agent import`, and `paseo import`,
/// including with options between `agent` and the subcommand.
#[test]
fn f43_is_bare_create_detects_paseo_agent_run_and_import() {
    for args in [
        &["agent", "run", "x"][..],
        &["agent", "--host", "local", "run", "x"][..],
        &["agent", "--host=local", "run", "x"][..],
        &["agent", "import", "s1"][..],
        &["agent", "--host", "local", "import", "s1"][..],
        &["import", "s1"][..],
        &["--host", "local", "import", "s1"][..],
    ] {
        assert!(
            rolekit_door::is_bare_create_command("paseo", args),
            "F-43: expected bare create for paseo {args:?}"
        );
        assert!(
            matches!(check("paseo", args), CheckResult::Deny { .. }),
            "F-43: expected Deny for paseo {args:?}"
        );
    }
    for args in [
        &["ls"][..],
        &["agent", "ls"][..],
        &["agent", "--host", "local", "ls"][..],
        &["agent", "inspect", "s1"][..],
    ] {
        assert!(
            !rolekit_door::is_bare_create_command("paseo", args),
            "F-43 control: paseo {args:?} is not a bare create"
        );
    }
}

/// G-09: `git checkout` and `git switch` deny force-create/reset (`-B`, `-C`, `--force-create`)
/// and protected branch targets, while allowing `git checkout -b feature-2`.
#[test]
fn g09_checkout_and_switch_flag_and_branch_checks() {
    for args in [
        &["checkout", "-B", "main"][..],
        &["checkout", "-Bmain"][..],
        &["switch", "-C", "main"][..],
        &["switch", "--force-create", "main"][..],
        &["switch", "--force-create=main"][..],
        &["checkout", "-b", "main"][..],
        &["switch", "-c", "main"][..],
        &["checkout", "main"][..],
        &["switch", "main"][..],
        &["checkout", "-f", "feature-2"][..],
        &["switch", "--discard-changes", "feature-2"][..],
    ] {
        assert!(
            matches!(check("git", args), CheckResult::Deny { .. }),
            "G-09: expected Deny for git {args:?}"
        );
    }
    for args in [
        &["checkout", "-b", "feature-2"][..],
        &["checkout", "-b", "feature-2", "main"][..],
        &["checkout", "-bmy-fix"][..],
        &["switch", "-c", "feature-2"][..],
        &["checkout", "--", "src/lib.rs"][..],
        &["checkout", "main", "--", "src/lib.rs"][..],
    ] {
        assert_eq!(
            check("git", args),
            CheckResult::Allow,
            "G-09 control: expected Allow for git {args:?}"
        );
    }
}
