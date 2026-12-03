use rolekit_door::{
    build_decided, check, door, CheckResult, Decided, Door, DoorContext, DoorError, DoorTable,
    Outcome, Sandbox, DEFAULT_DOOR_TABLE_JSON,
};
use serde_json::Value;
use std::collections::HashSet;

#[test]
fn unknown_kind_defaults_to_one_way() {
    let ctx = DoorContext {
        sandbox: Some(Sandbox::Worktree),
        hint: Some(Door::TwoWay),
    };
    assert_eq!(door("unmapped-effector-kind", &ctx), Door::OneWay);
    assert_eq!(door("", &ctx), Door::OneWay);
}

#[test]
fn two_way_row_without_sandbox_in_table_becomes_one_way() {
    let json = r#"[
        {
            "kind": "unsafe-edit",
            "effector": "write",
            "door": "two-way",
            "sandbox": null,
            "undo": "git checkout -- <path>"
        }
    ]"#;
    let table = DoorTable::from_json(json).expect("valid row JSON");
    let ctx = DoorContext {
        sandbox: Some(Sandbox::Worktree),
        hint: None,
    };
    assert_eq!(table.door("unsafe-edit", &ctx), Door::OneWay);
}

#[test]
fn two_way_row_without_undo_in_table_becomes_one_way() {
    let json = r#"[
        {
            "kind": "no-undo-edit",
            "effector": "write",
            "door": "two-way",
            "sandbox": "worktree",
            "undo": "   "
        }
    ]"#;
    let table = DoorTable::from_json(json).expect("valid row JSON");
    let ctx = DoorContext {
        sandbox: Some(Sandbox::Worktree),
        hint: None,
    };
    assert_eq!(table.door("no-undo-edit", &ctx), Door::OneWay);
}

#[test]
fn two_way_row_without_runtime_sandbox_becomes_one_way() {
    let missing_sandbox = DoorContext {
        sandbox: None,
        hint: None,
    };
    assert_eq!(door("worktree-write", &missing_sandbox), Door::OneWay);

    let wrong_sandbox = DoorContext {
        sandbox: Some(Sandbox::Draft),
        hint: None,
    };
    assert_eq!(door("worktree-write", &wrong_sandbox), Door::OneWay);
}

#[test]
fn caller_hint_cannot_lower_one_way_door() {
    let ctx = DoorContext {
        sandbox: Some(Sandbox::Worktree),
        hint: Some(Door::TwoWay),
    };
    assert_eq!(door("deploy", &ctx), Door::OneWay);
    assert_eq!(door("outward-send", &ctx), Door::OneWay);
    assert_eq!(door("protected-merge", &ctx), Door::OneWay);
}

#[test]
fn caller_hint_may_raise_two_way_door_to_one_way() {
    let ctx = DoorContext {
        sandbox: Some(Sandbox::Worktree),
        hint: Some(Door::OneWay),
    };
    assert_eq!(door("worktree-write", &ctx), Door::OneWay);
}

#[test]
fn every_row_of_door_table_passes_schema_validation() {
    let raw: Value =
        serde_json::from_str(DEFAULT_DOOR_TABLE_JSON).expect("door-table.json must be valid JSON");
    let rows = raw
        .as_array()
        .expect("door-table.json top-level must be an array");
    assert!(!rows.is_empty(), "door-table.json must not be empty");

    let allowed_keys: HashSet<&str> = ["kind", "effector", "door", "sandbox", "undo"]
        .into_iter()
        .collect();
    let allowed_sandboxes: HashSet<&str> = [
        "scope",
        "worktree",
        "branch",
        "draft",
        "staging",
        "soft-delete",
        "paused-schedule",
    ]
    .into_iter()
    .collect();

    let mut seen_kinds = HashSet::new();

    for (idx, row) in rows.iter().enumerate() {
        let obj = row
            .as_object()
            .unwrap_or_else(|| panic!("row {idx} must be a JSON object"));
        let keys: HashSet<&str> = obj.keys().map(String::as_str).collect();
        assert_eq!(keys, allowed_keys, "row {idx} must have exact schema keys");

        let kind = obj["kind"]
            .as_str()
            .unwrap_or_else(|| panic!("row {idx} kind must be a string"));
        assert!(!kind.trim().is_empty(), "row {idx} kind must be non-empty");
        assert!(
            seen_kinds.insert(kind.to_string()),
            "row {idx} duplicate kind: {kind}"
        );

        let effector = obj["effector"]
            .as_str()
            .unwrap_or_else(|| panic!("row {idx} effector must be a string"));
        assert!(
            !effector.trim().is_empty(),
            "row {idx} effector must be non-empty"
        );

        let door_str = obj["door"]
            .as_str()
            .unwrap_or_else(|| panic!("row {idx} door must be a string"));
        assert!(
            door_str == "one-way" || door_str == "two-way",
            "row {idx} ({kind}) invalid door: {door_str}"
        );

        let sandbox_val = &obj["sandbox"];
        if !sandbox_val.is_null() {
            let sb = sandbox_val
                .as_str()
                .unwrap_or_else(|| panic!("row {idx} ({kind}) sandbox must be null or string"));
            assert!(
                allowed_sandboxes.contains(sb),
                "row {idx} ({kind}) invalid sandbox: {sb}"
            );
        }

        let undo = obj["undo"]
            .as_str()
            .unwrap_or_else(|| panic!("row {idx} ({kind}) undo must be a string"));

        if door_str == "two-way" {
            assert!(
                !sandbox_val.is_null(),
                "row {idx} ({kind}) two-way row must specify a sandbox"
            );
            assert!(
                !undo.trim().is_empty(),
                "row {idx} ({kind}) two-way row must specify a non-empty undo template"
            );
        } else {
            assert!(
                sandbox_val.is_null(),
                "row {idx} ({kind}) one-way row must have sandbox: null"
            );
        }
    }

    let parsed = DoorTable::from_json(DEFAULT_DOOR_TABLE_JSON)
        .expect("door-table.json must deserialize into DoorTable");
    assert_eq!(parsed.rows().len(), rows.len());
}

#[test]
fn replay_audited_case_reversible_edit_in_worktree_is_two_way_proceed() {
    let ctx = DoorContext {
        sandbox: Some(Sandbox::Worktree),
        hint: None,
    };
    let computed = door("worktree-write", &ctx);
    assert_eq!(computed, Door::TwoWay);
    assert_eq!(computed.outcome(), Outcome::Proceed);

    let decided = build_decided("worktree-write", &ctx, "2026-12-02T19:55:00Z")
        .expect("two-way edit must produce a decided record");
    let row = DoorTable::default_table()
        .get("worktree-write")
        .expect("worktree-edit row exists")
        .clone();
    assert_eq!(
        decided,
        Decided {
            rule: row.kind,
            undo: row.undo,
            override_until: "2026-12-03T19:55:00Z".to_string(),
        }
    );

    assert_eq!(
        check("git", &["commit", "-m", "add door tests"]),
        CheckResult::Allow
    );
}

#[test]
fn replay_audited_case_production_deploy_is_one_way_wait() {
    let ctx = DoorContext {
        sandbox: Some(Sandbox::Staging),
        hint: Some(Door::TwoWay),
    };
    let computed = door("deploy", &ctx);
    assert_eq!(computed, Door::OneWay);
    assert_eq!(computed.outcome(), Outcome::Wait);

    assert_eq!(
        build_decided("deploy", &ctx, "2026-12-02T19:55:00Z"),
        Err(DoorError::NotTwoWay {
            kind: "deploy".to_string()
        })
    );

    assert_eq!(
        check("deploy", &["production", "--service", "api"]),
        CheckResult::Deny {
            command: "deploy production --service api".to_string()
        }
    );
}

#[test]
fn replay_audited_case_outward_message_in_owners_name_is_one_way() {
    let ctx = DoorContext {
        sandbox: Some(Sandbox::Draft),
        hint: Some(Door::TwoWay),
    };
    let computed = door("outward-send", &ctx);
    assert_eq!(computed, Door::OneWay);
    assert_eq!(computed.outcome(), Outcome::Wait);

    assert_eq!(
        build_decided("outward-send", &ctx, "2026-12-02T19:55:00Z"),
        Err(DoorError::NotTwoWay {
            kind: "outward-send".to_string()
        })
    );

    assert_eq!(
        check("send", &["slack", "client-a", "status update"]),
        CheckResult::Deny {
            command: "send slack client-a 'status update'".to_string()
        }
    );
}

#[test]
fn check_denies_all_gated_categories_with_exact_command() {
    // merge & protected push
    assert_eq!(
        check("git", &["merge", "wow/rolekit-door"]),
        CheckResult::Deny {
            command: "git merge wow/rolekit-door".to_string()
        }
    );
    assert_eq!(
        check("gh", &["pr", "merge", "42", "--squash"]),
        CheckResult::Deny {
            command: "gh pr merge 42 --squash".to_string()
        }
    );
    assert_eq!(
        check("git", &["push", "origin", "main"]),
        CheckResult::Deny {
            command: "git push origin main".to_string()
        }
    );
    assert_eq!(
        check("git", &["push", "--force", "origin", "wow/rolekit-door"]),
        CheckResult::Deny {
            command: "git push --force origin wow/rolekit-door".to_string()
        }
    );

    // deploy
    assert_eq!(
        check("deploy", &["prod"]),
        CheckResult::Deny {
            command: "deploy prod".to_string()
        }
    );

    // spend
    assert_eq!(
        check("spend", &["250", "compute-credits"]),
        CheckResult::Deny {
            command: "spend 250 compute-credits".to_string()
        }
    );

    // outward send
    assert_eq!(
        check("gh", &["pr", "comment", "12", "--body", "ready"]),
        CheckResult::Deny {
            command: "gh pr comment 12 --body ready".to_string()
        }
    );

    // credentials
    assert_eq!(
        check("security", &["find-generic-password", "-s", "service-a"]),
        CheckResult::Deny {
            command: "security find-generic-password -s service-a".to_string()
        }
    );
    assert_eq!(
        check("gh", &["auth", "login"]),
        CheckResult::Deny {
            command: "gh auth login".to_string()
        }
    );

    // permission or config change
    assert_eq!(
        check("chmod", &["755", "hook.sh"]),
        CheckResult::Deny {
            command: "chmod 755 hook.sh".to_string()
        }
    );
    assert_eq!(
        check("sudo", &["launchctl", "load", "agent.plist"]),
        CheckResult::Deny {
            command: "sudo launchctl load agent.plist".to_string()
        }
    );
    assert_eq!(
        check("git", &["config", "--global", "core.hooksPath", "hooks"]),
        CheckResult::Deny {
            command: "git config --global core.hooksPath hooks".to_string()
        }
    );
}

#[test]
fn check_allows_safe_two_way_commands_and_fails_closed_on_unknown() {
    assert_eq!(check("git", &["status"]), CheckResult::Allow);
    assert_eq!(
        check("git", &["push", "-u", "origin", "wow/rolekit-door"]),
        CheckResult::Allow
    );
    assert_eq!(
        check("gh", &["pr", "create", "--draft", "--title", "wip"]),
        CheckResult::Allow
    );
    assert_eq!(check("cargo", &["test"]), CheckResult::Allow);
    assert_eq!(
        check("rolekit", &["report", "--status", "DONE"]),
        CheckResult::Allow
    );

    // Fail closed on bare git push (target branch unknown without I/O)
    assert_eq!(
        check("git", &["push"]),
        CheckResult::Deny {
            command: "git push".to_string()
        }
    );

    // Fail closed on unknown verb
    assert_eq!(
        check("unrecognized-tool", &["--apply"]),
        CheckResult::Deny {
            command: "unrecognized-tool --apply".to_string()
        }
    );
}

#[test]
fn decided_record_computes_override_until_plus_24h_across_boundaries() {
    let ctx = DoorContext {
        sandbox: Some(Sandbox::Branch),
        hint: None,
    };

    // Year boundary
    let d1 =
        build_decided("push-unprotected", &ctx, "2026-12-31T23:30:00Z").expect("valid timestamp");
    assert_eq!(d1.override_until, "2027-01-01T23:30:00Z");

    // Leap year Feb 28 -> Feb 29
    let d2 = build_decided("push-unprotected", &ctx, "2024-02-28T12:00:00Z")
        .expect("valid leap year timestamp");
    assert_eq!(d2.override_until, "2024-02-29T12:00:00Z");

    // Non-leap year Feb 28 -> Mar 1
    let d3 = build_decided("push-unprotected", &ctx, "2026-02-28T12:00:00Z")
        .expect("valid non-leap year timestamp");
    assert_eq!(d3.override_until, "2026-03-01T12:00:00Z");

    // Invalid timestamp rejected
    assert_eq!(
        build_decided("push-unprotected", &ctx, "not-a-timestamp"),
        Err(DoorError::InvalidTimestamp("not-a-timestamp".to_string()))
    );
    assert_eq!(
        build_decided("push-unprotected", &ctx, "2026-02-29T12:00:00Z"),
        Err(DoorError::InvalidTimestamp(
            "2026-02-29T12:00:00Z".to_string()
        ))
    );

    // Timezone offset normalized to UTC + 24h
    let d4 = build_decided("push-unprotected", &ctx, "2026-12-02T22:00:00-03:00")
        .expect("valid offset timestamp");
    assert_eq!(d4.override_until, "2026-12-04T01:00:00Z");

    // Fractional seconds preserved
    let d5 = build_decided("push-unprotected", &ctx, "2026-12-02T19:55:00.250Z")
        .expect("valid fractional timestamp");
    assert_eq!(d5.override_until, "2026-12-03T19:55:00.250Z");

    // Serialized JSON uses exact SPEC field names: rule, undo, override_until
    let json = serde_json::to_value(&d1).expect("serialize Decided");
    let keys: HashSet<&str> = json
        .as_object()
        .expect("Decided serializes as object")
        .keys()
        .map(String::as_str)
        .collect();
    let expected: HashSet<&str> = ["rule", "undo", "override_until"].into_iter().collect();
    assert_eq!(keys, expected);
}

#[test]
fn door_table_rejects_duplicate_kinds_and_unknown_fields() {
    let dup = r#"[
        {"kind":"a","effector":"read","door":"two-way","sandbox":"worktree","undo":"noop"},
        {"kind":"a","effector":"read","door":"two-way","sandbox":"worktree","undo":"noop"}
    ]"#;
    assert!(matches!(
        DoorTable::from_json(dup),
        Err(DoorError::ParseTable(_))
    ));

    let extra = r#"[
        {"kind":"a","effector":"read","door":"two-way","sandbox":"worktree","undo":"noop","extra":1}
    ]"#;
    assert!(matches!(
        DoorTable::from_json(extra),
        Err(DoorError::ParseTable(_))
    ));
}

#[test]
fn check_handles_git_worktree_prefix_and_case_insensitive_protected_refs() {
    assert_eq!(
        check("git", &["-C", "/tmp/wt", "commit", "-m", "fix"]),
        CheckResult::Allow
    );
    assert_eq!(
        check("git", &["-C", "/tmp/wt", "merge", "feature"]),
        CheckResult::Deny {
            command: "git -C /tmp/wt merge feature".to_string()
        }
    );
    assert_eq!(
        check("git", &["push", "origin", "HEAD:refs/heads/MAIN"]),
        CheckResult::Deny {
            command: "git push origin HEAD:refs/heads/MAIN".to_string()
        }
    );
    assert_eq!(
        check("git", &["stash", "drop"]),
        CheckResult::Deny {
            command: "git stash drop".to_string()
        }
    );
    assert_eq!(
        check("gh", &["pr", "create", "--title", "ready-without-draft"]),
        CheckResult::Deny {
            command: "gh pr create --title ready-without-draft".to_string()
        }
    );
}

/// DOOR-9: the table holds the 23 effector ids of SPEC Section 7, with the SPEC door of each.
#[test]
fn door_table_has_the_spec_effector_ids() {
    let two = [
        "read",
        "spawn-researcher",
        "spawn-worker",
        "worktree-write",
        "push-unprotected",
        "draft-pr",
        "sandbox-test",
        "internal-choice",
        "job-pause",
        "archive-ephemeral",
        "docs-write",
        "report",
    ];
    let one = [
        "outward-send",
        "protected-merge",
        "deploy",
        "destructive-delete",
        "spend",
        "credentials",
        "client-write",
        "scope-cross",
        "strategy-change",
        "owner-fact",
        "unknown",
    ];
    let table = DoorTable::default_table();
    assert_eq!(table.rows().len(), 23);
    for id in two {
        assert_eq!(table.get(id).expect(id).door, Door::TwoWay, "{id}");
    }
    for id in one {
        assert_eq!(table.get(id).expect(id).door, Door::OneWay, "{id}");
    }
}

/// DOOR-10: the owner-topic registry is closed.
#[test]
fn owner_topic_registry_is_closed() {
    assert!(rolekit_door::is_owner_topic("pricing"));
    assert!(!rolekit_door::is_owner_topic("no-such-topic"));
}
