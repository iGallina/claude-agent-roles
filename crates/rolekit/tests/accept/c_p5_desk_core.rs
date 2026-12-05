//! Phase 5 acceptance tests: Owner Desk core (SPEC Sections 12.1, 12.2, 12.6).
//! Covers DSK-1..DSK-14, DSK-34, DSK-39.

use crate::mod_c::Sandbox;

fn write_create_payload(
    s: &Sandbox,
    name: &str,
    scope: &str,
    project: &str,
    subject: &str,
    origin_order_id: Option<&str>,
) -> String {
    let origin_part = match origin_order_id {
        Some(id) => format!(r#""origin_order_id":"{id}","#),
        None => String::new(),
    };
    let body = format!(
        r#"{{{origin_part}"scope":"{scope}","project":"{project}","decision_kind":"deploy","subject":"{subject}","epoch":"ep-1","title":"Approve {subject}","description":"Deploy build for {subject} to production","options":[{{"label":"Approve","effect":"deploy","undo":null}},{{"label":"Hold","effect":"internal-choice","undo":"resume"}}],"recommended":0,"filter_evidence":"owner-only","evidence_ref":"deploy","source_rev":"rev-1"}}"#
    );
    s.write_file(name, &body).to_string_lossy().into_owned()
}

#[test]
fn dsk_01_only_authorized_creator_may_create_desk_item() {
    // SPEC DSK-1 / plans/phase-5-desk-adapter.md: drill desk-flood step 2.
    // Only owner-facing role, a role with `desk_creator` in roster, or a code guard may create;
    // any other caller exits 2.
    let s = Sandbox::new();
    s.init_sandbox();

    s.run(&[
        "pool",
        "upsert",
        "default",
        "--provider",
        "default",
        "--scope",
        "client-a",
        "--allowed-scopes",
        "client-a",
        "--wip-limit",
        "5",
    ])
    .assert_ok("DSK-1: pool for the spawn");
    let worker = s.run(&[
        "spawn",
        "--role",
        "task-worker+fix-a",
        "--scope",
        "client-a",
    ]);
    worker.assert_ok("DSK-1: spawn non-creator worker");
    // The session id lives on the active lease, not in the spawn output.
    let worker_id = rusqlite::Connection::open(s.home().join("rolekit.db"))
        .unwrap()
        .query_row(
            "SELECT holder_session_id FROM leases WHERE role_key = ?1 AND state = 'active'",
            ["task-worker+fix-a"],
            |r| r.get::<_, String>(0),
        )
        .expect("DSK-1: an active lease holds the spawned session");
    let worker_id = worker_id.as_str();

    let payload = write_create_payload(
        &s,
        "dsk01.json",
        "client-a",
        "proj-a",
        "sub-1",
        Some("ord-1"),
    );
    let denied = s.run_as(worker_id, &["desk", "create", "--payload", &payload]);
    denied.assert_refused("DSK-1", "DSK-1: non-creator role must exit 2");

    let allowed = s.run(&["desk", "create", "--payload", &payload]);
    allowed.assert_ok("DSK-1: operator / authorized creator accepted");
}

#[test]
fn dsk_02_create_requires_origin_order_id_or_recorded_trigger_with_waiter() {
    // SPEC DSK-2 / plans/phase-5-desk-adapter.md: drill desk-flood step 2.
    // Work that nobody ordered makes no desk item.
    let s = Sandbox::new();
    s.init_sandbox();

    let unordered =
        write_create_payload(&s, "dsk02-none.json", "client-a", "proj-a", "unord", None);
    let refused = s.run(&["desk", "create", "--payload", &unordered]);
    refused.assert_refused(
        "DSK-2",
        "DSK-2: create without origin_order_id or trigger+waiter exits 2",
    );

    let ordered = write_create_payload(
        &s,
        "dsk02-ok.json",
        "client-a",
        "proj-a",
        "ord",
        Some("ord-42"),
    );
    let ok = s.run(&["desk", "create", "--payload", &ordered]);
    ok.assert_ok("DSK-2: create with origin_order_id accepted");
}

#[test]
fn dsk_03_concurrent_creates_same_dedupe_key_keep_one_item_and_all_waiters() {
    // SPEC DSK-3 / plans/phase-5-desk-adapter.md: desk::concurrent_creates_one_item & drill desk-flood step 2.
    // Unique constraint on dedupe_key (scope+project+kind+subject+epoch); concurrent creates attach to one item
    // and retain every waiter.
    let s = Sandbox::new();
    s.init_sandbox();

    let payloads: Vec<String> = (1..=4)
        .map(|i| {
            let body = format!(
                r#"{{"origin_order_id":"ord-3","scope":"client-a","project":"proj-a","decision_kind":"deploy","subject":"release-9","epoch":"ep-1","waiter":"task-worker+p{i}","title":"Release 9","description":"Approve release 9","options":[{{"label":"Approve","effect":"deploy","undo":null}}],"recommended":0,"filter_evidence":"owner-only","evidence_ref":"deploy","source_rev":"rev-1"}}"#
            );
            s.write_file(&format!("dsk03-{i}.json"), &body)
                .to_string_lossy()
                .into_owned()
        })
        .collect();

    let kids: Vec<_> = payloads
        .iter()
        .map(|p| s.spawn_child(&["desk", "create", "--payload", p], &[]))
        .collect();
    for k in kids {
        let out = k.wait_with_output().expect("wait child");
        assert_eq!(
            out.status.code(),
            Some(0),
            "DSK-3: concurrent create failed"
        );
    }

    let list = s.run(&["desk", "list", "--scope", "client-a", "--json"]);
    list.assert_ok("DSK-3: desk list --json");
    let v: serde_json::Value = serde_json::from_str(&list.out).expect("DSK-3: valid json");
    let items = v["items"].as_array().expect("DSK-3: items array");
    assert_eq!(
        items.len(),
        1,
        "DSK-3: concurrent creates must produce exactly 1 item"
    );
    let waiters = items[0]["waiters"].as_array().expect("DSK-3: waiters list");
    assert_eq!(waiters.len(), 4, "DSK-3: all 4 waiters must be preserved");
}

#[test]
fn dsk_04_no_merge_on_similar_title() {
    // SPEC DSK-4 / plans/phase-5-desk-adapter.md: desk::no_merge_on_title.
    // Code must never merge desk items because their titles are similar.
    let s = Sandbox::new();
    s.init_sandbox();

    let p1 = write_create_payload(
        &s,
        "dsk04-a.json",
        "client-a",
        "proj-a",
        "svc-alpha",
        Some("ord-a"),
    );
    let p2 = write_create_payload(
        &s,
        "dsk04-b.json",
        "client-a",
        "proj-a",
        "svc-beta",
        Some("ord-b"),
    );
    s.run(&["desk", "create", "--payload", &p1])
        .assert_ok("DSK-4: create first");
    s.run(&["desk", "create", "--payload", &p2])
        .assert_ok("DSK-4: create second");

    let list = s.run(&["desk", "list", "--scope", "client-a", "--json"]);
    list.assert_ok("DSK-4: desk list");
    let v: serde_json::Value = serde_json::from_str(&list.out).expect("DSK-4: json");
    assert_eq!(
        v["items"].as_array().map(Vec::len),
        Some(2),
        "DSK-4: distinct dedupe keys must stay 2 separate desk items"
    );
}

#[test]
fn dsk_05_closed_dedupe_key_refused_for_7d_unless_revision_changes() {
    // SPEC DSK-5 / plans/phase-5-desk-adapter.md: drill desk-flood step 2.
    // Closed dedupe_key fails for 7 days and prints recorded outcome, unless source revision changed.
    let mut s = Sandbox::new();
    s.init_sandbox();

    let p1 = write_create_payload(
        &s,
        "dsk05-r1.json",
        "client-a",
        "proj-a",
        "item-5",
        Some("ord-5"),
    );
    let c1 = s.run(&["desk", "create", "--payload", &p1]);
    c1.assert_ok("DSK-5: initial create");
    let key = c1.out.trim().to_string();

    s.run(&[
        "desk",
        "close",
        "--key",
        &key,
        "--outcome",
        "rejected-by-owner",
    ])
    .assert_ok("DSK-5: close item");

    s.set_now("2026-02-02T12:00:00Z"); // +2 days (< 7 days)
    let dup = s.run(&["desk", "create", "--payload", &p1]);
    dup.assert_refused("DSK-5", "DSK-5: closed dedupe_key within 7d must fail");
    assert!(
        dup.combined().contains("rejected-by-owner"),
        "DSK-5: refusal must print recorded outcome:\n{}",
        dup.combined()
    );

    // Same dedupe key with changed source_rev passes.
    let p2_body = std::fs::read_to_string(&p1)
        .unwrap()
        .replace("\"rev-1\"", "\"rev-2\"");
    let p2 = s.write_file("dsk05-r2.json", &p2_body);
    let rev_changed = s.run(&["desk", "create", "--payload", p2.to_str().unwrap()]);
    rev_changed.assert_ok("DSK-5: changed source revision must pass");
}

#[test]
fn dsk_06_role_project_burst_caps_from_roster_and_events_logged() {
    // SPEC DSK-6 / plans/phase-5-desk-adapter.md: drill desk-flood step 3.
    // Role, project, and burst caps come from roster data; every cap hit/refusal writes an events row.
    let s = Sandbox::new();
    s.init_sandbox();

    for i in 1..=6 {
        let p = write_create_payload(
            &s,
            &format!("dsk06-{i}.json"),
            "client-a",
            "proj-a",
            &format!("cap-{i}"),
            Some(&format!("ord-{i}")),
        );
        let _ = s.run(&["desk", "create", "--payload", &p]);
    }

    // DSK-28 (F-103): a cap hit writes its own `cap_hit` row.
    let events = s.run(&["events", "--kind", "cap_hit", "--json"]);
    events.assert_ok("DSK-6: query events");
    let v: serde_json::Value = serde_json::from_str(&events.out).expect("DSK-6: json events");
    assert!(
        v.as_array().is_some_and(|a| !a.is_empty()),
        "DSK-6: cap hits/refusals must write events rows:\n{}",
        events.out
    );
}

#[test]
fn dsk_07_above_cap_queues_item_and_refuses_spawn_never_drops() {
    // SPEC DSK-7 / plans/phase-5-desk-adapter.md: drill desk-flood step 3.
    // Above a cap: queue the valid desk item (never hide/drop) and refuse spawn (exit 2) with reason + next check time.
    let s = Sandbox::new();
    s.init_sandbox();

    let total = 12;
    for i in 1..=total {
        let p = write_create_payload(
            &s,
            &format!("dsk07-{i}.json"),
            "client-a",
            "proj-a",
            &format!("q-{i}"),
            Some(&format!("ord-{i}")),
        );
        s.run(&["desk", "create", "--payload", &p])
            .assert_ok("DSK-7: valid create must be accepted or queued, never dropped");
    }

    let list = s.run(&["desk", "list", "--scope", "client-a", "--all", "--json"]);
    list.assert_ok("DSK-7: list all desk items");
    let v: serde_json::Value = serde_json::from_str(&list.out).expect("DSK-7: json");
    let count = v["items"].as_array().map(Vec::len).unwrap_or(0);
    assert_eq!(
        count, total,
        "DSK-7: valid creates must equal open + queued (zero dropped)"
    );

    let sp = s.run(&[
        "spawn",
        "--role",
        "task-worker+extra",
        "--scope",
        "client-a",
    ]);
    sp.assert_refused("DSK-7", "DSK-7: spawn above cap must exit 2");
    assert!(
        sp.combined().contains("next") || sp.combined().contains("Z"),
        "DSK-7: spawn refusal must include reason and next check time:\n{}",
        sp.combined()
    );
}

#[test]
fn dsk_08_unknown_project_refused_with_exit_2() {
    // SPEC DSK-8 / plans/phase-5-desk-adapter.md: desk::unknown_project_refused.
    // Project outside closed roster project set exits 2.
    let s = Sandbox::new();
    s.init_sandbox();

    let p = write_create_payload(
        &s,
        "dsk08.json",
        "client-a",
        "unregistered-proj",
        "sub-8",
        Some("ord-8"),
    );
    let r = s.run(&["desk", "create", "--payload", &p]);
    r.assert_refused("DSK-8", "DSK-8: unknown project must exit 2");
}

#[test]
fn dsk_09_inflow_ceiling_from_roster_and_status_prints_7d_counters() {
    // SPEC DSK-9 / plans/phase-5-desk-adapter.md: desk::ceiling_from_roster_numbers.
    // inflow_ceiling computed from roster numbers (default 3 / 0.30 = 10/day);
    // `rolekit status` prints `reached_owner_7d` and `closed_by_owner_7d`.
    let s = Sandbox::new();
    s.init_sandbox();

    let st = s.run(&["status"]);
    st.assert_ok("DSK-9: rolekit status");
    assert!(
        st.out.contains("reached_owner_7d"),
        "DSK-9: status must print reached_owner_7d:\n{}",
        st.out
    );
    assert!(
        st.out.contains("closed_by_owner_7d"),
        "DSK-9: status must print closed_by_owner_7d:\n{}",
        st.out
    );
    // F-09: the exact value, not any line that happens to hold the digit 10.
    let ceiling = |out: &str, want: &str| {
        let line = format!("inflow_ceiling {want}");
        assert!(
            out.lines().any(|l| l.trim() == line),
            "DSK-9: status must print `{line}`:\n{out}"
        );
    };
    ceiling(&st.out, "10");

    // The same status on a roster with 6 / 0.5 = 12.
    s.write_file(
        "roster.json",
        r#"{"roles":{"owner-desk":{"kind":"perennial","area_required":false,"provider":"default","pool":"default","scope":"default"}},
            "provider_model_map":{"default":{"options":[],"models":[]}},
            "desk":{"owner_role":"owner-desk","creators":[],"projects":["proj-a"],
                    "caps":{"owner_throughput_per_day":6,"owner_share":0.5}}}"#,
    );
    let st = s.run(&["status"]);
    st.assert_ok("DSK-9: status with roster caps");
    ceiling(&st.out, "12");
}

#[test]
fn dsk_10_inflow_above_ceiling_refuses_spawn() {
    // SPEC DSK-10 / plans/phase-5-desk-adapter.md: drill desk-flood step 3.
    // While inflow exceeds inflow_ceiling (default 10/day), spawn refusal of DSK-7 applies.
    let s = Sandbox::new();
    s.init_sandbox();

    for i in 1..=11 {
        let p = write_create_payload(
            &s,
            &format!("dsk10-{i}.json"),
            "client-a",
            "proj-a",
            &format!("ceil-{i}"),
            Some(&format!("ord-{i}")),
        );
        let _ = s.run(&["desk", "create", "--payload", &p]);
    }

    let sp = s.run(&[
        "spawn",
        "--role",
        "task-worker+over-ceiling",
        "--scope",
        "client-a",
    ]);
    sp.assert_refused(
        "DSK-10",
        "DSK-10: spawn while inflow > inflow_ceiling must exit 2",
    );
}

#[test]
fn dsk_11_owner_queue_requires_valid_filter_evidence() {
    // SPEC DSK-11 / plans/phase-5-desk-adapter.md: drill desk-flood step 4.
    // A desk item reaches the owner only with filter_evidence `hands` or `owner-only` and a registry record.
    let s = Sandbox::new();
    s.init_sandbox();

    let body = r#"{"origin_order_id":"ord-11","scope":"client-a","project":"proj-a","decision_kind":"internal","subject":"no-ev","epoch":"ep-1","title":"Routine choice","description":"No filter evidence","options":[{"label":"A","effect":"internal-choice","undo":"undo-a"}],"recommended":0,"source_rev":"rev-1"}"#;
    let p = s.write_file("dsk11.json", body);

    let r = s.run(&["desk", "create", "--payload", p.to_str().unwrap()]);
    r.assert_refused(
        "DSK-11",
        "DSK-11: desk item without valid filter_evidence cannot reach owner",
    );
}

#[test]
fn dsk_12_hands_filter_requires_registered_hands_step() {
    // SPEC DSK-12 / plans/phase-5-desk-adapter.md: desk::hands_registry.
    // `hands` must name a step from the hands registry:
    // device pairing, keychain, hardware token, firewall prompt, payment confirmation.
    let s = Sandbox::new();
    s.init_sandbox();

    for (idx, step) in [
        "device pairing",
        "keychain",
        "hardware token",
        "firewall prompt",
        "payment confirmation",
    ]
    .iter()
    .enumerate()
    {
        let body = format!(
            r#"{{"origin_order_id":"ord-12-{idx}","scope":"client-a","project":"proj-a","kind":"hands","decision_kind":"hands","subject":"h-{idx}","epoch":"ep-1","title":"Hands step {idx}","description":"Run {step}","options":[{{"label":"Done","effect":"credentials","undo":null}}],"recommended":0,"filter_evidence":"hands","evidence_ref":"{step}","est_minutes":5,"source_rev":"rev-1"}}"#
        );
        let p = s.write_file(&format!("dsk12-ok-{idx}.json"), &body);
        s.run(&["desk", "create", "--payload", p.to_str().unwrap()])
            .assert_ok(&format!("DSK-12: registered hands step `{step}` must pass"));
    }

    let bad = r#"{"origin_order_id":"ord-12-bad","scope":"client-a","project":"proj-a","kind":"hands","decision_kind":"hands","subject":"h-bad","epoch":"ep-1","title":"Unregistered hands","description":"Custom manual step","options":[{"label":"Done","effect":"credentials","undo":null}],"recommended":0,"filter_evidence":"hands","evidence_ref":"unregistered-step","est_minutes":5,"source_rev":"rev-1"}"#;
    let p_bad = s.write_file("dsk12-bad.json", bad);
    let r = s.run(&["desk", "create", "--payload", p_bad.to_str().unwrap()]);
    r.assert_refused("DSK-12", "DSK-12: unregistered hands step must exit 2");
}

#[test]
fn dsk_13_owner_only_registry_and_owner_fact_lookup_record() {
    // SPEC DSK-13 / plans/phase-5-desk-adapter.md: desk::owner_only_registry & drill desk-flood step 4.
    // `owner-only` must name a one-way door row or registered owner topic; `owner-fact` requires lookup proof.
    let s = Sandbox::new();
    s.init_sandbox();

    // Two-way effector masquerading as owner-only -> refused.
    let two_way = r#"{"origin_order_id":"ord-13-tw","scope":"client-a","project":"proj-a","decision_kind":"worktree","subject":"tw-1","epoch":"ep-1","title":"Edit branch","description":"Two-way edit","options":[{"label":"Edit","effect":"worktree-write","undo":"git reset"}],"recommended":0,"filter_evidence":"owner-only","evidence_ref":"worktree-write","source_rev":"rev-1"}"#;
    let p_tw = s.write_file("dsk13-tw.json", two_way);
    s.run(&["desk", "create", "--payload", p_tw.to_str().unwrap()])
        .assert_refused(
            "DSK-13",
            "DSK-13: two-way effector cannot pass owner-only filter",
        );

    // owner-fact without lookup record -> refused.
    let no_lookup = r#"{"origin_order_id":"ord-13-nl","scope":"client-a","project":"proj-a","decision_kind":"fact","subject":"fact-1","epoch":"ep-1","title":"Need owner fact","description":"Missing lookup proof","options":[{"label":"Answer","effect":"owner-fact","undo":null}],"recommended":0,"filter_evidence":"owner-only","evidence_ref":"owner-fact","source_rev":"rev-1"}"#;
    let p_nl = s.write_file("dsk13-nl.json", no_lookup);
    s.run(&["desk", "create", "--payload", p_nl.to_str().unwrap()])
        .assert_refused(
            "DSK-13",
            "DSK-13: owner-fact without lookup record must exit 2",
        );

    // owner-fact WITH lookup record -> accepted. Code records the lookup; the payload names the
    // `events` id of that record (F-89), never free text.
    let rec = s.run(&[
        "desk",
        "record-lookup",
        "--scope",
        "client-a",
        "--subject",
        "fact-2",
    ]);
    rec.assert_ok("DSK-13: record-lookup");
    let with_lookup = format!(
        r#"{{"origin_order_id":"ord-13-ok","scope":"client-a","project":"proj-a","decision_kind":"fact","subject":"fact-2","epoch":"ep-1","title":"Need owner fact","description":"Checked docs and memory","options":[{{"label":"Answer","effect":"owner-fact","undo":null}}],"recommended":0,"filter_evidence":"owner-only","evidence_ref":"owner-fact","lookup_proof":"{}","source_rev":"rev-1"}}"#,
        rec.out.trim()
    );
    let with_lookup = with_lookup.as_str();
    let p_ok = s.write_file("dsk13-ok.json", with_lookup);
    s.run(&["desk", "create", "--payload", p_ok.to_str().unwrap()])
        .assert_ok("DSK-13: owner-fact with lookup proof accepted");
}

#[test]
fn dsk_14_status_prints_defects_and_misses_counters() {
    // SPEC DSK-14 / plans/phase-5-desk-adapter.md: drill desk-flood step 4.
    // Force 1 filter defect and 1 miss (closed without owner then overridden); `rolekit status` prints both.
    let s = Sandbox::new();
    s.init_sandbox();

    s.run(&[
        "desk",
        "record-defect",
        "--scope",
        "client-a",
        "--reason",
        "filter-bypass",
    ])
    .assert_ok("DSK-14: record defect");
    s.run(&[
        "desk",
        "record-miss",
        "--scope",
        "client-a",
        "--reason",
        "owner-override",
    ])
    .assert_ok("DSK-14: record miss");

    let st = s.run(&["status"]);
    st.assert_ok("DSK-14: rolekit status");
    assert!(
        st.out.contains("defects 1"),
        "DSK-14: status must print `defects 1` after one defect:\n{}",
        st.out
    );
    assert!(
        st.out.contains("misses 1"),
        "DSK-14: status must print `misses 1` after one miss:\n{}",
        st.out
    );
}

#[test]
fn dsk_34_create_refuses_caller_supplied_code_owned_fields() {
    // SPEC DSK-34 / plans/phase-5-desk-adapter.md: desk::code_fields_refused_from_caller.
    // Model drafts title/description/options/labels/notes/links/est_minutes only;
    // supplying code-owned fields (key, priority, state, door, created_at) exits 2.
    let s = Sandbox::new();
    s.init_sandbox();

    for (field, val) in [
        ("key", "\"DESK-999\""),
        ("priority", "1"),
        ("state", "\"owner_queue\""),
        ("door", "\"two-way\""),
        ("created_at", "\"2026-01-31T12:00:00Z\""),
    ] {
        let body = format!(
            r#"{{"origin_order_id":"ord-34","scope":"client-a","project":"proj-a","decision_kind":"deploy","subject":"f-{field}","epoch":"ep-1","title":"Test","description":"Supplying code field","options":[{{"label":"Go","effect":"deploy","undo":null}}],"recommended":0,"filter_evidence":"owner-only","evidence_ref":"deploy","source_rev":"rev-1","{field}":{val}}}"#
        );
        let p = s.write_file(&format!("dsk34-{field}.json"), &body);
        let r = s.run(&["desk", "create", "--payload", p.to_str().unwrap()]);
        r.assert_refused(
            "DSK-34",
            &format!("DSK-34: caller supplying code-owned field `{field}` must exit 2"),
        );
    }
}

#[test]
fn dsk_39_money_or_external_due_date_never_expires() {
    // SPEC DSK-39 / plans/phase-5-desk-adapter.md: drill desk-flood step 5.
    // Advance clock past expiry: regular item expires, money item and external-due-date item remain open.
    let mut s = Sandbox::new();
    s.init_sandbox();

    let normal = s.write_file(
        "dsk39-normal.json",
        r#"{"origin_order_id":"ord-39a","scope":"client-a","project":"proj-a","decision_kind":"strategy","subject":"normal-1","epoch":"ep-1","title":"Regular item","description":"Can expire","options":[{"label":"Yes","effect":"strategy-change","undo":null}],"recommended":0,"filter_evidence":"owner-only","evidence_ref":"strategy-change","source_rev":"rev-1"}"#,
    );
    let money = s.write_file(
        "dsk39-money.json",
        r#"{"origin_order_id":"ord-39b","scope":"client-a","project":"proj-a","decision_kind":"spend","subject":"money-1","epoch":"ep-1","title":"Invoice approval","description":"Has money","options":[{"label":"Pay","effect":"spend","undo":null}],"recommended":0,"filter_evidence":"owner-only","evidence_ref":"spend","source_rev":"rev-1"}"#,
    );
    let ext_due = s.write_file(
        "dsk39-ext.json",
        r#"{"origin_order_id":"ord-39c","scope":"client-a","project":"proj-a","decision_kind":"outward","subject":"ext-1","epoch":"ep-1","title":"Filing deadline","description":"External due date","options":[{"label":"Send","effect":"outward-send","undo":null}],"recommended":0,"filter_evidence":"owner-only","evidence_ref":"outward-send","external_due_at":"2026-02-02T12:00:00Z","source_rev":"rev-1"}"#,
    );

    let k_norm = s.run(&["desk", "create", "--payload", normal.to_str().unwrap()]);
    k_norm.assert_ok("DSK-39: create normal");
    let k_money = s.run(&["desk", "create", "--payload", money.to_str().unwrap()]);
    k_money.assert_ok("DSK-39: create money");
    let k_ext = s.run(&["desk", "create", "--payload", ext_due.to_str().unwrap()]);
    k_ext.assert_ok("DSK-39: create external-due");

    s.set_now("2026-03-15T12:00:00Z");
    s.run(&["tick", "--now", "2026-03-15T12:00:00Z"])
        .assert_ok("DSK-39: tick past expiry");

    let list = s.run(&["desk", "list", "--scope", "client-a", "--all", "--json"]);
    list.assert_ok("DSK-39: desk list after tick");
    let v: serde_json::Value = serde_json::from_str(&list.out).expect("DSK-39: json");
    let items = v["items"].as_array().expect("DSK-39: items");

    let state_of = |key: &str| {
        items
            .iter()
            .find(|it| it["key"].as_str() == Some(key))
            .and_then(|it| it["state"].as_str())
            .unwrap_or("")
            .to_string()
    };
    assert_eq!(
        state_of(k_norm.out.trim()),
        "expired",
        "DSK-39: normal item must expire"
    );
    assert_ne!(
        state_of(k_money.out.trim()),
        "expired",
        "DSK-39: money item must never expire"
    );
    assert_ne!(
        state_of(k_ext.out.trim()),
        "expired",
        "DSK-39: external-due-date item must never expire"
    );
}
