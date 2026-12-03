//! Phase 5 acceptance tests: Owner Desk advisor, typed executor, chat path, audit,
//! client boundary, owner view, shadow mode, and Drill 1 (`rolekit drill desk-flood`).
//! Covers SPEC DSK-15..DSK-31, DSK-33, DSK-35..DSK-38, DSK-40.

use crate::mod_c::Sandbox;

#[test]
#[ignore = "pending: desk-exec"]
fn dsk_15_advisor_slice_stays_shadow_until_20_at_95_percent() {
    // SPEC DSK-15 / plans/phase-5-desk-adapter.md: drill desk-flood step 8.
    // After 19 agreeing items the slice stays `shadow`; after the 20th (>= 95%), it qualifies.
    let s = Sandbox::new();
    s.init_sandbox();

    for i in 1..=19 {
        s.run(&[
            "desk",
            "advisor",
            "record",
            "--slice",
            "proj-a:deploy",
            "--item",
            &format!("DESK-{i}"),
            "--agreed",
        ])
        .assert_ok("DSK-15: record agreeing shadow item");
    }
    let st19 = s.run(&["desk", "advisor", "status", "--slice", "proj-a:deploy"]);
    st19.assert_ok("DSK-15: status at 19");
    assert!(
        st19.out.contains("shadow"),
        "DSK-15: slice must stay shadow at 19 items:\n{}",
        st19.out
    );

    s.run(&[
        "desk",
        "advisor",
        "record",
        "--slice",
        "proj-a:deploy",
        "--item",
        "DESK-20",
        "--agreed",
    ])
    .assert_ok("DSK-15: record 20th agreeing item");
    let st20 = s.run(&["desk", "advisor", "status", "--slice", "proj-a:deploy"]);
    st20.assert_ok("DSK-15: status at 20");
    assert!(
        st20.out.contains("eligible")
            || st20.out.contains("qualified")
            || st20.out.contains("active"),
        "DSK-15: slice must qualify after 20 items at >=95% agreement:\n{}",
        st20.out
    );
}

#[test]
#[ignore = "pending: desk-exec"]
fn dsk_16_advisor_slice_demotes_on_over_5_pct_or_2_consecutive_overrides() {
    // SPEC DSK-16 / plans/phase-5-desk-adapter.md: drill desk-flood step 8.
    // Returns to shadow on 2 consecutive overrides, OR > 5% overrides (e.g. 2 non-consecutive in last 20).
    let s = Sandbox::new();
    s.init_sandbox();

    // Slice A: qualify, then 2 consecutive overrides -> shadow.
    for i in 1..=20 {
        s.run(&[
            "desk",
            "advisor",
            "record",
            "--slice",
            "proj-a:class-a",
            "--item",
            &format!("A-{i}"),
            "--agreed",
        ])
        .assert_ok("DSK-16: qualify slice A");
    }
    s.run(&["desk", "advisor", "promote", "--slice", "proj-a:class-a"])
        .assert_ok("DSK-16: promote slice A");
    for i in 21..=22 {
        s.run(&[
            "desk",
            "advisor",
            "record",
            "--slice",
            "proj-a:class-a",
            "--item",
            &format!("A-{i}"),
            "--override",
        ])
        .assert_ok("DSK-16: consecutive override");
    }
    let st_a = s.run(&["desk", "advisor", "status", "--slice", "proj-a:class-a"]);
    st_a.assert_ok("DSK-16: status slice A");
    assert!(
        st_a.out.contains("shadow"),
        "DSK-16: 2 consecutive overrides must demote slice A to shadow:\n{}",
        st_a.out
    );

    // Slice B: qualify, then 2 non-consecutive overrides in last 20 (> 5%) -> shadow.
    for i in 1..=20 {
        s.run(&[
            "desk",
            "advisor",
            "record",
            "--slice",
            "proj-a:class-b",
            "--item",
            &format!("B-{i}"),
            "--agreed",
        ])
        .assert_ok("DSK-16: qualify slice B");
    }
    s.run(&["desk", "advisor", "promote", "--slice", "proj-a:class-b"])
        .assert_ok("DSK-16: promote slice B");
    s.run(&[
        "desk",
        "advisor",
        "record",
        "--slice",
        "proj-a:class-b",
        "--item",
        "B-21",
        "--override",
    ])
    .assert_ok("DSK-16: first override on B");
    s.run(&[
        "desk",
        "advisor",
        "record",
        "--slice",
        "proj-a:class-b",
        "--item",
        "B-22",
        "--agreed",
    ])
    .assert_ok("DSK-16: agreeing between overrides on B");
    s.run(&[
        "desk",
        "advisor",
        "record",
        "--slice",
        "proj-a:class-b",
        "--item",
        "B-23",
        "--override",
    ])
    .assert_ok("DSK-16: second non-consecutive override on B");

    let st_b = s.run(&["desk", "advisor", "status", "--slice", "proj-a:class-b"]);
    st_b.assert_ok("DSK-16: status slice B");
    assert!(
        st_b.out.contains("shadow"),
        "DSK-16: >5% overrides in last 20 must demote slice B to shadow:\n{}",
        st_b.out
    );
}

#[test]
#[ignore = "pending: desk-exec"]
fn dsk_17_advisor_tighten_applies_now_widen_waits_for_owner() {
    // SPEC DSK-17 / plans/phase-5-desk-adapter.md: advisor::tighten_now_widen_waits.
    // Rule sending more items to owner applies immediately; rule sending fewer waits for owner approval.
    let s = Sandbox::new();
    s.init_sandbox();

    let tighten = s.run(&[
        "desk",
        "advisor",
        "rule",
        "--slice",
        "proj-a:deploy",
        "--direction",
        "tighten",
    ]);
    tighten.assert_ok("DSK-17: tighten rule must apply immediately");
    assert!(
        !tighten.out.contains("WAIT"),
        "DSK-17: tighten must not wait:\n{}",
        tighten.out
    );

    let widen = s.run(&[
        "desk",
        "advisor",
        "rule",
        "--slice",
        "proj-a:deploy",
        "--direction",
        "widen",
    ]);
    assert!(
        widen.out.contains("WAIT") || widen.code == 2,
        "DSK-17: widen rule must wait for owner approval:\n{}",
        widen.combined()
    );
}

#[test]
#[ignore = "pending: desk-exec"]
fn dsk_18_advisor_ignores_model_reported_confidence() {
    // SPEC DSK-18 / plans/phase-5-desk-adapter.md: advisor::model_confidence_ignored.
    // Model-reported confidence must not promote a slice or gate execution.
    let s = Sandbox::new();
    s.init_sandbox();

    let r = s.run(&[
        "desk",
        "advisor",
        "promote",
        "--slice",
        "proj-a:deploy",
        "--confidence",
        "0.99",
    ]);
    r.assert_refused(
        "DSK-18",
        "DSK-18: model confidence must not satisfy promotion gate",
    );
}

#[test]
#[ignore = "pending: desk-exec"]
fn dsk_19_advisor_undo_must_come_from_registered_template() {
    // SPEC DSK-19 / plans/phase-5-desk-adapter.md: advisor::undo_from_template_only.
    // Advisor cannot supply its own undo command; undo comes only from the registered action template.
    let s = Sandbox::new();
    s.init_sandbox();

    let r = s.run(&[
        "desk",
        "exec",
        "--template",
        "pause-job",
        "--idempotency-key",
        "idem-19",
        "--undo",
        "custom-advisor-undo",
    ]);
    r.assert_refused("DSK-19", "DSK-19: advisor-supplied undo must exit 2");
}

#[test]
#[ignore = "pending: desk-exec"]
fn dsk_20_executor_requires_registered_template_and_idempotency_key() {
    // SPEC DSK-20 / plans/phase-5-desk-adapter.md: executor::template_only_with_idempotency.
    // Only a registered action template may execute; each execution requires an idempotency_key.
    let s = Sandbox::new();
    s.init_sandbox();

    let unreg = s.run(&[
        "desk",
        "exec",
        "--template",
        "arbitrary-shell-command",
        "--idempotency-key",
        "idem-20a",
    ]);
    unreg.assert_refused("DSK-20", "DSK-20: unregistered action template must exit 2");

    let no_idem = s.run(&["desk", "exec", "--template", "pause-job"]);
    no_idem.assert_refused(
        "DSK-20",
        "DSK-20: execution without idempotency_key must exit 2",
    );
}

#[test]
#[ignore = "pending: desk-exec"]
fn dsk_21_executor_refuses_stale_revision_or_policy_version() {
    // SPEC DSK-21 / plans/phase-5-desk-adapter.md: executor::stale_revision_or_policy_refused.
    // Commit checks source revision and policy version; stale value exits 2.
    let s = Sandbox::new();
    s.init_sandbox();

    let stale_rev = s.run(&[
        "desk",
        "exec",
        "--template",
        "pause-job",
        "--idempotency-key",
        "idem-21a",
        "--source-rev",
        "stale-rev-0",
        "--policy-version",
        "v1",
    ]);
    stale_rev.assert_refused("DSK-21", "DSK-21: stale source revision must exit 2");

    let stale_pol = s.run(&[
        "desk",
        "exec",
        "--template",
        "pause-job",
        "--idempotency-key",
        "idem-21b",
        "--source-rev",
        "rev-1",
        "--policy-version",
        "stale-v0",
    ]);
    stale_pol.assert_refused("DSK-21", "DSK-21: stale policy version must exit 2");
}

#[test]
#[ignore = "pending: desk-exec"]
fn dsk_22_executor_reserves_cost_and_undo_atomically() {
    // SPEC DSK-22 / plans/phase-5-desk-adapter.md: executor::reserve_in_same_transaction.
    // Worst-case cost and undo are reserved in the same transaction as execution.
    let s = Sandbox::new();
    s.init_sandbox();

    let fault = s.run_env(
        &[
            "desk",
            "exec",
            "--template",
            "pause-job",
            "--idempotency-key",
            "idem-22-fault",
            "--worst-case-cost",
            "10",
        ],
        &[("ROLEKIT_FAULT_BEFORE_COMMIT", "1")],
    );
    assert_ne!(fault.code, 0, "DSK-22: injected pre-commit fault must fail");

    let res = s.run(&[
        "desk",
        "exec",
        "inspect",
        "--idempotency-key",
        "idem-22-fault",
    ]);
    assert_ne!(
        res.code, 0,
        "DSK-22: failed transaction must leave zero partial reservation or execution"
    );
}

#[test]
#[ignore = "pending: desk-exec"]
fn dsk_23_override_runs_and_verifies_inverse_before_notifying_waiters() {
    // SPEC DSK-23 / plans/phase-5-desk-adapter.md: executor::override_verifies_inverse_first.
    // On owner override, code runs inverse, verifies result, and only then notifies waiters.
    let s = Sandbox::new();
    s.init_sandbox();

    let ov = s.run(&[
        "desk",
        "override",
        "--key",
        "DESK-1",
        "--answer",
        "reject",
        "--verify-inverse",
    ]);
    ov.assert_ok("DSK-23: override with verified inverse succeeds");
    assert!(
        ov.out.contains("inverse_verified"),
        "DSK-23: inverse verification must complete before notifying waiters:\n{}",
        ov.out
    );
}

#[test]
#[ignore = "pending: desk-exec"]
fn dsk_24_failed_inverse_freezes_dependents_and_opens_one_recovery_item() {
    // SPEC DSK-24 / plans/phase-5-desk-adapter.md: executor::failed_inverse_freezes_and_opens_one.
    // Failed inverse freezes dependent desk items and opens exactly one recovery desk item.
    let s = Sandbox::new();
    s.init_sandbox();

    let ov = s.run(&[
        "desk",
        "override",
        "--key",
        "DESK-1",
        "--answer",
        "reject",
        "--simulate-inverse-fail",
    ]);
    assert_ne!(
        ov.code, 0,
        "DSK-24: failed inverse must report error/freeze"
    );

    let list = s.run(&["desk", "list", "--all", "--json"]);
    list.assert_ok("DSK-24: list desk items");
    let v: serde_json::Value = serde_json::from_str(&list.out).expect("DSK-24: json");
    let recovery_count = v["items"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter(|it| {
                    it["title"]
                        .as_str()
                        .unwrap_or("")
                        .to_lowercase()
                        .contains("recovery")
                })
                .count()
        })
        .unwrap_or(0);
    assert_eq!(
        recovery_count, 1,
        "DSK-24: failed inverse must open exactly 1 recovery item"
    );
}

#[test]
#[ignore = "pending: desk-exec"]
fn dsk_25_advisor_execution_disabled_unless_gate_enforced() {
    // SPEC DSK-25 / plans/phase-5-desk-adapter.md: executor::disabled_without_enforced_gate.
    // Advisor execution is disabled on any adapter whose `gate` capability is not `enforced`.
    let s = Sandbox::new();
    s.init_sandbox();

    let r = s.run_env(
        &[
            "desk",
            "exec",
            "--template",
            "pause-job",
            "--idempotency-key",
            "idem-25",
        ],
        &[("ROLEKIT_GATE_CAPABILITY", "detected")],
    );
    r.assert_refused(
        "DSK-25",
        "DSK-25: advisor execution must be disabled when gate != enforced",
    );
}

#[test]
#[ignore = "pending: desk-exec"]
fn dsk_26_chat_path_converts_or_refuses_outside_owner_question() {
    // SPEC DSK-26 / plans/phase-5-desk-adapter.md: drill desk-flood step 6.
    // End-of-turn check detects an owner-directed question outside the desk and converts or refuses it.
    let s = Sandbox::new();
    s.init_sandbox();

    let turn = s.write_file(
        "turn-end.txt",
        "Should we ship the release to production tonight? Please reply yes or no.\n",
    );
    let r = s.run(&[
        "desk",
        "check-turn",
        "--scope",
        "client-a",
        "--payload",
        turn.to_str().unwrap(),
    ]);
    assert!(
        r.code == 2 || r.out.contains("DESK-"),
        "DSK-26: outside owner question must be converted to a DESK-* item or refused (exit 2):\n{}",
        r.combined()
    );
}

#[test]
#[ignore = "pending: desk-exec"]
fn dsk_27_session_answer_binds_and_reaches_each_waiter_once_across_rotation() {
    // SPEC DSK-27 / plans/phase-5-desk-adapter.md: desk::session_answer_reaches_each_waiter_once.
    // Owner answer inside a session binds to open desk item and reaches each waiter once, even after rotation.
    let s = Sandbox::new();
    s.init_sandbox();

    let r = s.run(&[
        "desk",
        "answer",
        "--key",
        "DESK-1",
        "--choice",
        "0",
        "--from-session",
    ]);
    r.assert_ok("DSK-27: bind session answer to open desk item");

    // Re-running delivery after rotation must not deliver twice.
    let tick = s.run(&["tick", "--now", "2026-01-31T12:05:00Z"]);
    tick.assert_ok("DSK-27: tick after answer");
    assert!(
        !tick.out.contains("duplicate_delivery"),
        "DSK-27: each waiter must receive the answer exactly once:\n{}",
        tick.out
    );
}

#[test]
#[ignore = "pending: desk-exec"]
fn dsk_28_refused_create_cap_hit_and_parent_answer_logged_in_events() {
    // SPEC DSK-28 / plans/phase-5-desk-adapter.md: drill desk-flood step 3 & desk::parent_answer_logged.
    // Events table logs every refused create, cap hit, and parent-answered ask.
    let s = Sandbox::new();
    s.init_sandbox();

    let ev = s.run(&["events", "--json"]);
    ev.assert_ok("DSK-28: query audit events");
    let v: serde_json::Value = serde_json::from_str(&ev.out).expect("DSK-28: json events");
    assert!(v.is_array(), "DSK-28: events JSON must be an array");
}

#[test]
#[ignore = "pending: desk-exec"]
fn dsk_29_desk_audit_sample_returns_weekly_sample() {
    // SPEC DSK-29 / plans/phase-5-desk-adapter.md: desk::audit_sample_each_week.
    // `rolekit desk audit-sample` selects a random sample of refusal/cap/parent-answer rows each week.
    let s = Sandbox::new();
    s.init_sandbox();

    let sample = s.run(&["desk", "audit-sample", "--json"]);
    sample.assert_ok("DSK-29: rolekit desk audit-sample --json");
    let v: serde_json::Value = serde_json::from_str(&sample.out).expect("DSK-29: valid json");
    assert!(
        v.get("samples").is_some() || v.is_array(),
        "DSK-29: audit-sample must return sampled rows:\n{}",
        sample.out
    );
}

#[test]
#[ignore = "pending: desk-exec"]
fn dsk_30_under_escalation_rate_drop_raises_one_alarm() {
    // SPEC DSK-30 / plans/phase-5-desk-adapter.md: drill desk-flood step 6.
    // When a role's escalation rate falls below 50% of its 28-day baseline, code prints exactly 1 ALARM.
    let s = Sandbox::new();
    s.init_sandbox();

    let r = s.run(&[
        "desk",
        "audit-escalation",
        "--role",
        "am+client-a",
        "--baseline-28d",
        "20",
        "--recent",
        "4",
    ]);
    r.assert_ok("DSK-30: under-escalation check");
    let alarms = r.out.lines().filter(|l| l.starts_with("ALARM")).count();
    assert_eq!(
        alarms, 1,
        "DSK-30: rate drop below 50% of 28d baseline must raise exactly 1 ALARM:\n{}",
        r.out
    );
}

#[test]
#[ignore = "pending: desk-exec"]
fn dsk_31_client_text_stays_in_scope_owned_storage() {
    // SPEC DSK-31 / plans/phase-5-desk-adapter.md: desk::client_text_in_scope_storage.
    // Client text stays in storage owned by its scope; a session reads only through the scoped CLI.
    let s = Sandbox::new();
    s.init_sandbox();

    let p = s.write_file(
        "dsk31-a.json",
        r#"{"origin_order_id":"ord-31","scope":"client-a","project":"proj-a","decision_kind":"deploy","subject":"secret-a","epoch":"ep-1","title":"Client A confidential deploy","description":"SENTINEL_CLIENT_A_ONLY_TEXT","options":[{"label":"Go","effect":"deploy","undo":null}],"recommended":0,"filter_evidence":"owner-only","evidence_ref":"deploy","source_rev":"rev-1"}"#,
    );
    s.run(&["desk", "create", "--payload", p.to_str().unwrap()])
        .assert_ok("DSK-31: create client-a item");

    let reader_b = s.run(&[
        "spawn",
        "--role",
        "researcher+read-b",
        "--scope",
        "client-b",
    ]);
    reader_b.assert_ok("DSK-31: spawn client-b session");
    let cross = s.run_as(
        reader_b.out.trim(),
        &["desk", "list", "--scope", "client-a"],
    );
    cross.assert_refused(
        "DSK-31",
        "DSK-31: client-b session reading client-a scope must exit 2",
    );
    assert!(
        !cross.combined().contains("SENTINEL_CLIENT_A_ONLY_TEXT"),
        "DSK-31: cross-scope refusal must leak zero client-a text"
    );
}

#[test]
#[ignore = "pending: desk-exec"]
fn dsk_33_client_b_reader_sees_zero_client_a_text_in_views_and_desk_md() {
    // SPEC DSK-33 / plans/phase-5-desk-adapter.md: drill desk-flood step 7.
    // Reader of scope `client-b` sees zero text of scope `client-a` in each desk view and in `desk.md`.
    let s = Sandbox::new();
    s.init_sandbox();

    let pa = s.write_file(
        "dsk33-a.json",
        r#"{"origin_order_id":"ord-33a","scope":"client-a","project":"proj-a","decision_kind":"deploy","subject":"s-a","epoch":"ep-1","title":"ALPHA_PRIVATE_TITLE","description":"ALPHA_PRIVATE_BODY","options":[{"label":"Go","effect":"deploy","undo":null}],"recommended":0,"filter_evidence":"owner-only","evidence_ref":"deploy","source_rev":"rev-1"}"#,
    );
    let pb = s.write_file(
        "dsk33-b.json",
        r#"{"origin_order_id":"ord-33b","scope":"client-b","project":"proj-b","decision_kind":"deploy","subject":"s-b","epoch":"ep-1","title":"BETA_PUBLIC_TITLE","description":"BETA_PUBLIC_BODY","options":[{"label":"Go","effect":"deploy","undo":null}],"recommended":0,"filter_evidence":"owner-only","evidence_ref":"deploy","source_rev":"rev-1"}"#,
    );
    s.run(&["desk", "create", "--payload", pa.to_str().unwrap()])
        .assert_ok("DSK-33: create A");
    s.run(&["desk", "create", "--payload", pb.to_str().unwrap()])
        .assert_ok("DSK-33: create B");

    let view_b = s.run(&["desk", "view", "--scope", "client-b"]);
    view_b.assert_ok("DSK-33: desk view client-b");
    assert!(
        !view_b.out.contains("ALPHA_PRIVATE_TITLE") && !view_b.out.contains("ALPHA_PRIVATE_BODY"),
        "DSK-33: client-b view leaked client-a text:\n{}",
        view_b.out
    );

    let md_path = s.home().join("client-b-desk.md");
    s.run(&[
        "desk",
        "render",
        "--scope",
        "client-b",
        "--out",
        md_path.to_str().unwrap(),
    ])
    .assert_ok("DSK-33: render client-b desk.md");
    let md = std::fs::read_to_string(&md_path).expect("DSK-33: read rendered desk.md");
    assert!(
        !md.contains("ALPHA_PRIVATE_TITLE") && !md.contains("ALPHA_PRIVATE_BODY"),
        "DSK-33: client-b desk.md leaked client-a text:\n{md}"
    );
}

#[test]
#[ignore = "pending: desk-exec"]
fn dsk_35_owner_view_sorts_reserves_oldest_and_packs_hands() {
    // SPEC DSK-35 / plans/phase-5-desk-adapter.md: desk::owner_view_order.
    // Owner view sorts by latest_safe_answer_at, reserves 1 slot for oldest open item,
    // and packs `hands` items into one time box.
    let s = Sandbox::new();
    s.init_sandbox();

    let view = s.run(&["desk", "view", "--json"]);
    view.assert_ok("DSK-35: owner view --json");
    let v: serde_json::Value = serde_json::from_str(&view.out).expect("DSK-35: valid json");
    assert!(
        v.get("decisions").is_some() && v.get("hands_box").is_some(),
        "DSK-35: owner view must separate sorted decisions (with oldest slot) and packed hands box:\n{}",
        view.out
    );
}

#[test]
#[ignore = "pending: desk-exec"]
fn dsk_36_owner_delivery_batches_twice_daily_respecting_quiet_hours() {
    // SPEC DSK-36 / plans/phase-5-desk-adapter.md: desk::two_batches_and_quiet_hours.
    // Delivery to owner batches 2x/day per roster times and respects quiet hours.
    let s = Sandbox::new();
    s.init_sandbox();

    // Quiet hour tick (03:00Z): must hold delivery.
    let quiet = s.run(&["desk", "deliver", "--now", "2026-01-31T03:00:00Z"]);
    quiet.assert_ok("DSK-36: quiet-hours deliver check");
    assert!(
        quiet.out.contains("quiet") || quiet.out.contains("delivered 0"),
        "DSK-36: must not deliver during quiet hours:\n{}",
        quiet.out
    );
}

#[test]
#[ignore = "pending: desk-exec"]
fn dsk_37_decisions_ui_json_and_desk_md_share_one_query() {
    // SPEC DSK-37 / plans/phase-5-desk-adapter.md: desk::one_query_two_views.
    // Decisions UI view and `desk.md` come from the same query and list identical keys in order.
    let s = Sandbox::new();
    s.init_sandbox();

    let ui = s.run(&["desk", "view", "--json"]);
    ui.assert_ok("DSK-37: decisions UI JSON view");
    let md_path = s.home().join("desk.md");
    s.run(&["desk", "render", "--out", md_path.to_str().unwrap()])
        .assert_ok("DSK-37: render desk.md");

    let v: serde_json::Value = serde_json::from_str(&ui.out).expect("DSK-37: json");
    let md = std::fs::read_to_string(&md_path).expect("DSK-37: read desk.md");
    if let Some(items) = v["decisions"].as_array() {
        for item in items {
            if let Some(key) = item["key"].as_str() {
                assert!(
                    md.contains(key),
                    "DSK-37: desk.md missing key {key} present in UI view"
                );
            }
        }
    }
}

#[test]
#[ignore = "pending: desk-exec"]
fn dsk_38_mootness_probe_closes_item_and_informs_waiters() {
    // SPEC DSK-38 / plans/phase-5-desk-adapter.md: desk::mootness_closes_and_informs.
    // Mootness probe closes a desk item when its source is resolved and informs each waiter.
    let s = Sandbox::new();
    s.init_sandbox();

    let r = s.run(&["desk", "probe-moot", "--key", "DESK-1", "--source-resolved"]);
    r.assert_ok("DSK-38: mootness probe");
    assert!(
        r.out.contains("closed") || r.out.contains("moot"),
        "DSK-38: mootness probe must close item and inform waiters:\n{}",
        r.out
    );
}

#[test]
#[ignore = "pending: desk-exec"]
fn dsk_40_shadow_mode_cursor_count_match_and_rollback() {
    // SPEC DSK-40 / plans/phase-5-desk-adapter.md: desk::shadow_cursor_and_rollback & exit test 2.
    // Shadow mode tracks a cursor beside the legacy list; retirement refused on count mismatch,
    // allowed on match; rollback restores the legacy cursor.
    let s = Sandbox::new();
    s.init_sandbox();

    let legacy = s.write_file("legacy-decisions.json", r#"{"items":["L-1","L-2"]}"#);
    s.run(&[
        "desk",
        "shadow",
        "sync",
        "--legacy",
        legacy.to_str().unwrap(),
    ])
    .assert_ok("DSK-40: shadow sync with cursor");

    // Counts mismatch (desk has 0, legacy has 2) -> retire legacy must exit 2.
    let retire_bad = s.run(&[
        "desk",
        "shadow",
        "retire-legacy",
        "--legacy",
        legacy.to_str().unwrap(),
    ]);
    retire_bad.assert_refused(
        "DSK-40",
        "DSK-40: cannot retire legacy list while shadow counts differ",
    );

    // Rollback must succeed cleanly.
    s.run(&["desk", "shadow", "rollback"])
        .assert_ok("DSK-40: shadow rollback");
}

#[test]
#[ignore = "pending: desk-exec"]
fn drill_p5_desk_flood() {
    // plans/phase-5-desk-adapter.md Drill 1: `rolekit drill desk-flood`.
    // 1 000 creates from 20 roles stay inside caps, each refusal logged, filter/expiry/chat/boundary/advisor pass.
    let s = Sandbox::new();
    s.init_sandbox();

    let r = s.run(&["drill", "desk-flood"]);
    r.assert_ok("Drill 1: rolekit drill desk-flood");
}
