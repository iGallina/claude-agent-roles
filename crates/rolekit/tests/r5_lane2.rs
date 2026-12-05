//! Round 5, lane 2 (ledger and delegate): black-box tests driving the `rolekit` binary on a LIVE
//! home (no `--sandbox`: the sandbox returns Ok before the gate). Covers H-10, H-11 and H-15.
//! Offline: temp ROLEKIT_HOME, the fake runner, an injected clock.
#![allow(dead_code)]

#[path = "accept/mod_a.rs"]
mod mod_a;

use mod_a::{Sandbox, T0};
use rolekit::runner::Fake;
use serde_json::json;

const SOLO: &str = include_str!("../../../presets/solo.json");
const SIX: &str = include_str!("../../../presets/six-roles.json");

/// A live home (operator token present, no sandbox mark) with `roster` written.
fn live(roster: &str) -> Sandbox {
    let s = Sandbox::bare();
    s.ok(&["init"]);
    std::fs::write(s.home().join("roster.json"), roster).unwrap();
    s
}

fn default_pool(s: &Sandbox) {
    s.ok(&[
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
        "5",
    ]);
}

fn bind(s: &Sandbox, key: &str) -> String {
    let sid = s.fake_spawn(&[&format!("role={key}"), "scope=default"]);
    s.ok(&["set", key, &sid, "--name", key, "--desc", "r5 lane2"]);
    sid
}

/// The one live child session of `role`, and the prompt file its spawn spec names.
fn child_prompt(s: &Sandbox, role: &str) -> (String, String) {
    let ids = s.sessions(&[&format!("role={role}")]);
    assert_eq!(ids.len(), 1, "one child session for {role}: {ids:?}");
    let spec = Fake::persisted(s.home())
        .unwrap()
        .spawn_spec_of(&ids[0])
        .expect("spawn spec recorded");
    (ids[0].clone(), spec.prompt_path)
}

// ---- H-10 -------------------------------------------------------------------------------------

#[test]
fn h10_delegate_refuses_a_key_shape_the_roster_forbids_key_4() {
    let s = live(SOLO);
    default_pool(&s);
    let owner = bind(&s, "owner-desk");
    let payload = s.file("p.md", "do it");
    let leases_before = s.count("leases", "1=1");
    let messages_before = s.count("messages", "1=1");

    for role in ["task-worker", "owner-desk+extra"] {
        let r = s.as_session(&owner, &["delegate", "--role", role, "--payload", &payload]);
        assert_eq!(r.code, 2, "H-10 {role}:\n{}", r.all());
        assert!(r.all().contains("KEY-4"), "H-10 {role}:\n{}", r.all());
        assert_eq!(
            s.count("leases", "1=1"),
            leases_before,
            "H-10 {role}: 0 new leases"
        );
        assert_eq!(
            s.count("messages", "1=1"),
            messages_before,
            "H-10 {role}: 0 new rows"
        );
        assert_eq!(
            s.sessions(&[&format!("role={role}")]).len(),
            0,
            "H-10 {role}: 0 sessions started"
        );
    }
}

// ---- H-11 -------------------------------------------------------------------------------------

#[test]
fn h11_delegate_prompt_ends_with_the_fixed_report_line_without_an_origin() {
    let s = live(SOLO);
    default_pool(&s);
    let owner = bind(&s, "owner-desk");
    let payload = s.file("b.md", "do the delegated task");

    let args = [
        "delegate",
        "--role",
        "task-worker+ok",
        "--payload",
        &payload,
        "--idempotency-key",
        "k1",
    ];
    let r1 = s.ok_as(&owner, &args);
    let (sid1, prompt1) = child_prompt(&s, "task-worker+ok");
    let text1 = std::fs::read_to_string(&prompt1).unwrap();
    assert!(
        text1.ends_with(rolekit::spawn::admit::FIXED_REPORT_LINE),
        "prompt file must end with the fixed report line:\n{text1}"
    );

    let r2 = s.ok_as(&owner, &args);
    assert_eq!(r1.out.trim(), r2.out.trim(), "same row id on repeat");
    let (sid2, prompt2) = child_prompt(&s, "task-worker+ok");
    assert_eq!(sid1, sid2, "a repeat starts no second session");
    assert_eq!(prompt1, prompt2, "a repeat keeps the prompt path");
    let text2 = std::fs::read_to_string(&prompt2).unwrap();
    assert_eq!(text1, text2, "a repeat must not change the prompt bytes");
    assert_eq!(
        text2
            .matches(rolekit::spawn::admit::FIXED_REPORT_LINE)
            .count(),
        1,
        "the fixed line appears once:\n{text2}"
    );
}

#[test]
fn h11_delegate_prompt_with_an_origin_ends_with_the_line_once_after_a_repeat_key() {
    let s = live(SOLO);
    default_pool(&s);
    let owner = bind(&s, "owner-desk");

    let origin = s.file(
        "origin.json",
        &json!({
            "who": "owner",
            "at": T0,
            "verbatim": "Keep this origin once only.",
            "source": "test://origin/1"
        })
        .to_string(),
    );
    let order = s.file("order.md", "order body");
    s.ok(&[
        "send",
        "--to-role",
        "owner-desk",
        "--payload",
        &order,
        "--origin",
        &origin,
    ]);
    s.ok(&["deliver"]);

    let payload = s.file("b.md", "do the delegated task");
    let args = [
        "delegate",
        "--role",
        "task-worker+ok",
        "--payload",
        &payload,
        "--idempotency-key",
        "k1",
    ];
    let r1 = s.ok_as(&owner, &args);
    let (sid1, prompt1) = child_prompt(&s, "task-worker+ok");
    let text1 = std::fs::read_to_string(&prompt1).unwrap();
    assert!(
        text1.ends_with(rolekit::spawn::admit::FIXED_REPORT_LINE),
        "prompt file must end with the fixed report line:\n{text1}"
    );
    assert!(
        text1.contains("Keep this origin once only."),
        "origin missing:\n{text1}"
    );

    let r2 = s.ok_as(&owner, &args);
    assert_eq!(r1.out.trim(), r2.out.trim(), "same row id on repeat");
    let (sid2, prompt2) = child_prompt(&s, "task-worker+ok");
    assert_eq!(sid1, sid2, "a repeat starts no second session");
    assert_eq!(prompt1, prompt2, "a repeat keeps the prompt path");
    let text2 = std::fs::read_to_string(&prompt2).unwrap();
    assert_eq!(text1, text2, "a repeat must not change the prompt bytes");
    assert_eq!(
        text2
            .matches(rolekit::spawn::admit::FIXED_REPORT_LINE)
            .count(),
        1,
        "the fixed line appears once:\n{text2}"
    );
}

// ---- H-15 -------------------------------------------------------------------------------------

#[test]
fn h15_parent_suffix_follows_the_parent_area_requirement() {
    use rolekit::ledger::cli::FileRoster;
    use rolekit::ledger::traits::RosterView;

    // No roster.json: `FileRoster::load` reads the built-in solo preset, whose owner-desk takes
    // no area. The child's task part must not leak into the parent key.
    let solo_home = tempfile::tempdir().unwrap();
    let solo = FileRoster::load(solo_home.path()).unwrap();
    assert_eq!(
        solo.parent("task-worker+a"),
        Some("owner-desk".to_string()),
        "solo: owner-desk takes no area"
    );

    // six-roles: project-manager has area_required true, so the area part is kept.
    let six_home = tempfile::tempdir().unwrap();
    std::fs::write(six_home.path().join("roster.json"), SIX).unwrap();
    let six = FileRoster::load(six_home.path()).unwrap();
    assert_eq!(
        six.parent("task-worker+a"),
        Some("project-manager+a".to_string()),
        "six-roles: project-manager requires an area"
    );
    assert_eq!(
        six.parent("account-manager+a"),
        Some("chief-of-staff".to_string()),
        "six-roles: chief-of-staff takes no area"
    );
}
