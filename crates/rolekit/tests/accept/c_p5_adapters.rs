//! Phase 5 acceptance tests: Adapters (`paseo`, `cli`, `fake`), `doctor`, and Drill 2.
//! Covers SPEC ADP-1..ADP-5, DSK-32 (doctor file mode), and `rolekit drill adapter --fixture paseo`.

use crate::mod_c::{Sandbox, find_store_file, has_uuid_like};
use std::fs;
use std::os::unix::fs::PermissionsExt;

const VERBS: [&str; 6] = ["spawn", "send", "report", "rotate", "archive", "gate"];
const LEVELS: [&str; 3] = ["enforced", "detected", "open"];

#[test]
fn adp_01_capability_levels_and_pinned_version() {
    // SPEC ADP-1 / plans/phase-5-desk-adapter.md: drill adapter step 3.
    // Each adapter declares one capability level per verb and pins its runner version.
    let s = Sandbox::new();
    s.init_sandbox();

    let doc = s.run(&["doctor"]);
    doc.assert_ok("rolekit doctor");

    for verb in VERBS {
        let line = doc
            .out
            .lines()
            .find(|l| l.contains(verb))
            .unwrap_or_else(|| panic!("ADP-1: doctor output missing verb {verb}:\n{}", doc.out));
        assert!(
            LEVELS.iter().any(|lvl| line.contains(lvl)),
            "ADP-1: verb {verb} must declare enforced|detected|open, got: {line}"
        );
    }
    assert!(
        doc.out.to_lowercase().contains("version") || doc.out.to_lowercase().contains("pinned"),
        "ADP-1: doctor must report pinned runner version:\n{}",
        doc.out
    );
}

#[test]
fn adp_02_conformance_passes_on_fake_and_cli() {
    // SPEC ADP-2 / plans/phase-5-desk-adapter.md: drill adapter step 2.
    // Conformance suite of all six runner calls passes on `fake` and on `cli`.
    for adapter in ["fake", "cli"] {
        let mut s = Sandbox::new();
        s.set_runner(adapter);
        s.init_sandbox();

        let r = s.run(&["drill", "adapter", "--conformance", adapter]);
        r.assert_ok(&format!("ADP-2: conformance on {adapter}"));
    }
}

#[test]
fn adp_03_paseo_replay_no_daemon_and_zero_sends_to_retired() {
    // SPEC ADP-3 / plans/phase-5-desk-adapter.md: drill adapter step 1.
    // Replay recorded paseo observations with no daemon: turn failure -> rotation,
    // manual archive -> vacant + alarm, old permission prompt -> BLOCKED,
    // unsupported model -> spawn refusal, zero sends to any retired session.
    let s = Sandbox::new();
    s.init_sandbox();

    let r = s.run(&["drill", "adapter", "--fixture", "paseo"]);
    r.assert_ok("ADP-3: drill adapter --fixture paseo");
    let out = r.combined();
    assert!(
        out.contains("ALARM") || out.contains("vacant"),
        "ADP-3: expected manual-archive alarm/vacant transition:\n{out}"
    );
    assert!(
        out.contains("BLOCKED"),
        "ADP-3: expected old permission prompt BLOCKED row:\n{out}"
    );
    assert!(
        out.contains("zero send calls to a retired session (0)"),
        "ADP-3: must prove zero sends to retired sessions:\n{out}"
    );
    assert!(
        out.contains("step 4: ok") && out.contains("uncertain"),
        "OUT-3: drill adapter step 4 must prove uncertain on probe timeout:\n{out}"
    );
}

#[test]
fn adp_04_doctor_reports_capabilities_sha_ids_drift_and_desk() {
    // SPEC ADP-4 / plans/phase-5-desk-adapter.md: drill adapter step 3.
    // Prints capability levels, installed SHA vs repo head, literal session ids outside leases,
    // leases with no session, sessions with no lease, and count + oldest age of open desk items.
    let s = Sandbox::new();
    s.init_sandbox();

    let doc = s.run(&["doctor"]);
    doc.assert_ok("ADP-4: rolekit doctor");

    assert!(
        !has_uuid_like(&doc.out),
        "ADP-4: sandbox doctor must print zero literal session ids:\n{}",
        doc.out
    );
    for verb in VERBS {
        assert!(
            doc.out.contains(verb),
            "ADP-4: missing verb {verb}:\n{}",
            doc.out
        );
    }
    let lower = doc.out.to_lowercase();
    assert!(
        lower.contains("sha"),
        "ADP-4: doctor must print installed SHA vs head:\n{}",
        doc.out
    );
    assert!(
        lower.contains("desk"),
        "ADP-4: doctor must print open desk item count and oldest age:\n{}",
        doc.out
    );
}

#[test]
fn adp_05_no_full_enforcement_claim_when_not_all_enforced() {
    // SPEC ADP-5 / plans/phase-5-desk-adapter.md: doctor::no_full_enforcement_claim.
    // CLI output must not claim full enforcement while any verb is `detected` or `open`.
    // Use the `cli` adapter so non-enforced verbs are guaranteed present (F-09).
    let mut s = Sandbox::new();
    s.set_runner("cli");
    s.init_sandbox();

    let doc = s.run(&["doctor"]);
    doc.assert_ok("ADP-5: rolekit doctor with cli runner");

    assert!(
        doc.out.contains("detected") || doc.out.contains("open"),
        "ADP-5: cli adapter must declare non-enforced verbs:\n{}",
        doc.out
    );
    let lower = doc.out.to_lowercase();
    assert!(
        !lower.contains("full enforcement") && !lower.contains("fully enforced"),
        "ADP-5: must not claim full enforcement when a verb is detected/open:\n{}",
        doc.out
    );
    assert!(
        doc.out.contains("Not enforced:"),
        "ADP-5: must list non-enforced verbs:\n{}",
        doc.out
    );
}

#[test]
fn dsk_32_doctor_reports_wide_store_file_mode_as_blocker() {
    // SPEC DSK-32 / plans/phase-5-desk-adapter.md: doctor::store_file_mode.
    // Aggregate store file must be readable only by operator; wider mode is a release blocker.
    let s = Sandbox::new();
    s.init_sandbox();

    let store_path = find_store_file(s.home())
        .expect("DSK-32: init --sandbox must create a SQLite store file under ROLEKIT_HOME");

    fs::set_permissions(&store_path, fs::Permissions::from_mode(0o644))
        .expect("widen store file permissions");
    let wide = s.run(&["doctor"]);
    assert_ne!(
        wide.code,
        0,
        "DSK-32: doctor must report wider store file mode (0644) as a release blocker:\n{}",
        wide.combined()
    );
    let msg = wide.combined().to_lowercase();
    assert!(
        msg.contains("dsk-32") || msg.contains("mode") || msg.contains("blocker"),
        "DSK-32: expected blocker diagnostic for wide file mode:\n{}",
        wide.combined()
    );

    fs::set_permissions(&store_path, fs::Permissions::from_mode(0o600))
        .expect("restrict store file permissions to 0600");
    let tight = s.run(&["doctor"]);
    tight.assert_ok("DSK-32: doctor passes with 0600 store file mode");
}

#[test]
fn drill_p5_adapter_paseo() {
    // plans/phase-5-desk-adapter.md Drill 2: `rolekit drill adapter --fixture paseo`.
    let s = Sandbox::new();
    s.init_sandbox();

    let r = s.run(&["drill", "adapter", "--fixture", "paseo"]);
    r.assert_ok("Drill 2: rolekit drill adapter --fixture paseo");
}
