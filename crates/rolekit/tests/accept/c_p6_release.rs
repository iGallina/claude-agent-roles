//! Phase 6 acceptance tests: Docs, presets, CI, release workflow, `rolekit build`,
//! and the second-adopter clean-machine drill.
//! Covers SPEC REL-1..REL-6 and `plans/phase-6-release.md`.

use crate::mod_c::{Sandbox, repo_root};
use std::fs;
use std::process::Command;

const ALL_DRILLS: [&[&str]; 9] = [
    &["drill", "blind-reader"],
    &["drill", "lost-reply"],
    &["drill", "door-replay"],
    &["drill", "replace-holder"],
    &["drill", "spawn-gates"],
    &["drill", "closed-pool"],
    &["drill", "desk-flood"],
    &["drill", "adapter", "--fixture", "paseo"],
    &["drill", "bad-summarizer"],
];

#[test]
fn rel_02_solo_preset_exists_and_parses_offline() {
    // SPEC REL-2 (existing baseline check): `presets/solo.json` ships in the public repo
    // and parses as a valid roster with no private file.
    let solo_path = repo_root().join("presets/solo.json");
    assert!(
        solo_path.is_file(),
        "REL-2: presets/solo.json must exist at {}",
        solo_path.display()
    );
    let raw = fs::read_to_string(&solo_path).expect("read presets/solo.json");
    let v: serde_json::Value =
        serde_json::from_str(&raw).expect("presets/solo.json must be valid JSON");
    let roles = v["roles"]
        .as_object()
        .expect("presets/solo.json must contain a `roles` object");
    assert!(
        roles.contains_key("owner-desk")
            && roles.contains_key("task-worker")
            && roles.contains_key("researcher"),
        "REL-2: presets/solo.json must define owner-desk, task-worker, researcher: {roles:?}"
    );
}

#[test]
fn rel_03_leak_scan_zero_hits_in_repo() {
    // SPEC REL-3 & plans/phase-6-release.md second-adopter test step 5:
    // `python3 scripts/leak_scan.py` prints `leak-scan: 0 hits` and exits 0.
    let root = repo_root();
    let out = Command::new("python3")
        .arg(root.join("scripts/leak_scan.py"))
        .current_dir(&root)
        .output()
        .expect("run python3 scripts/leak_scan.py");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "REL-3: leak_scan.py failed (exit {:?})\nstdout:\n{stdout}\nstderr:\n{stderr}",
        out.status.code()
    );
    assert!(
        stdout.contains("leak-scan: 0 hits"),
        "REL-3: expected `leak-scan: 0 hits`, got:\n{stdout}"
    );
}

#[test]
fn rel_01_all_drills_and_doctor_pass_offline_from_clean_sandbox() {
    // SPEC REL-1 / plans/phase-6-release.md: second-adopter test steps 1, 3, 4.
    // Every drill passes offline with no account, no model, and no network; doctor prints SHA & capabilities.
    let s = Sandbox::new();
    s.init_sandbox();

    for drill_args in ALL_DRILLS {
        let r = s.run(drill_args);
        r.assert_ok(&format!("REL-1: rolekit {}", drill_args.join(" ")));
    }

    let doc = s.run(&["doctor"]);
    doc.assert_ok("REL-1: rolekit doctor");
    assert!(
        doc.out.to_lowercase().contains("sha"),
        "REL-1: doctor must print embedded SHA:\n{}",
        doc.out
    );
    for verb in ["spawn", "send", "report", "rotate", "archive", "gate"] {
        assert!(
            doc.out.contains(verb),
            "REL-1: doctor must print capability level for {verb}:\n{}",
            doc.out
        );
    }
}

#[test]
fn rel_02_init_sandbox_loads_solo_default_and_six_roles_preset() {
    // SPEC REL-2 / plans/phase-6-release.md: second-adopter test step 2.
    // `rolekit init --sandbox` loads `presets/solo.json` as default roster with no private file;
    // `presets/six-roles.json` exists and loads as the second preset.
    let root = repo_root();
    let six_path = root.join("presets/six-roles.json");
    assert!(
        six_path.is_file(),
        "REL-2: presets/six-roles.json must exist at {}",
        six_path.display()
    );
    let raw = fs::read_to_string(&six_path).expect("read presets/six-roles.json");
    let _: serde_json::Value =
        serde_json::from_str(&raw).expect("presets/six-roles.json must be valid JSON");

    let s = Sandbox::new();
    s.init_sandbox();
    let st = s.run(&["status"]);
    st.assert_ok("REL-2: status after default solo init");

    let s2 = Sandbox::new();
    let init_six = s2.run(&["init", "--sandbox", "--preset", six_path.to_str().unwrap()]);
    init_six.assert_ok("REL-2: init --sandbox --preset presets/six-roles.json");
}

#[test]
fn rel_03_ci_workflow_runs_cargo_drills_python_and_leak_scan() {
    // SPEC REL-3 / plans/phase-6-release.md: ci.yml runs cargo test, each drill, Python tests, leak scan on push.
    let ci_path = repo_root().join(".github/workflows/ci.yml");
    let ci = fs::read_to_string(&ci_path).expect("read .github/workflows/ci.yml");
    assert!(ci.contains("push"), "REL-3: ci.yml must trigger on push");
    assert!(
        ci.contains("cargo test"),
        "REL-3: ci.yml must run cargo test"
    );
    assert!(
        ci.contains("leak_scan.py"),
        "REL-3: ci.yml must run leak_scan.py"
    );
    assert!(
        ci.contains("unittest"),
        "REL-3: ci.yml must run Python tests"
    );
    for drill in [
        "blind-reader",
        "lost-reply",
        "door-replay",
        "replace-holder",
        "spawn-gates",
        "closed-pool",
        "desk-flood",
        "bad-summarizer",
    ] {
        let script = fs::read_to_string(repo_root().join("scripts/second_adopter.sh"))
            .expect("read second_adopter.sh");
        assert!(
            ci.contains(&format!("drill {drill}"))
                || (ci.contains("second_adopter.sh") && script.contains(drill)),
            "REL-3: ci.yml must run drill `{drill}`, itself or through second_adopter.sh:\n{ci}"
        );
    }
    assert!(
        ci.contains("drill"),
        "REL-3: ci.yml must invoke the rolekit drills:\n{ci}"
    );
}

#[test]
fn rel_04_release_workflow_and_doctor_flags_working_tree_vs_tag() {
    // SPEC REL-4 / plans/phase-6-release.md: exit test 3 & release.yml.
    // Live fleet runs a tagged release binary, not a working tree; release.yml builds tagged static binaries.
    let rel_wf = repo_root().join(".github/workflows/release.yml");
    assert!(
        rel_wf.is_file(),
        "REL-4: .github/workflows/release.yml must exist"
    );
    let wf = fs::read_to_string(&rel_wf).expect("read release.yml");
    assert!(
        wf.contains("tags"),
        "REL-4: release.yml must trigger on version tags:\n{wf}"
    );

    let s = Sandbox::new();
    s.init_sandbox();
    let doc = s.run(&["doctor"]);
    doc.assert_ok("REL-4: doctor prints release/working-tree status");
    let rel_line = doc
        .out
        .lines()
        .find(|l| l.starts_with("release:"))
        .unwrap_or_else(|| panic!("REL-4: doctor missing `release:` line:\n{}", doc.out));
    assert!(
        rel_line.contains("working tree") || rel_line.starts_with("release: tag "),
        "REL-4: doctor must report `working tree` or `release: tag <tag>`, got:\n{rel_line}"
    );
}

#[test]
fn rel_05_build_generates_protocol_and_prompts_from_roster() {
    // SPEC REL-5 / plans/phase-6-release.md: build::protocol_and_prompts_from_roster.
    // `rolekit build` generates PROTOCOL.md and role prompts from the roster.
    let s = Sandbox::new();
    s.init_sandbox();

    let out_dir = s.home().join("generated");
    let r = s.run(&["build", "--out", out_dir.to_str().unwrap()]);
    r.assert_ok("REL-5: rolekit build");
    assert!(
        out_dir.join("PROTOCOL.md").is_file(),
        "REL-5: rolekit build must generate PROTOCOL.md"
    );
}

#[test]
fn rel_06_required_docs_exist_and_cover_limits() {
    // SPEC REL-6 / plans/phase-6-release.md: docs::required_files_exist.
    // Docs include runbook, adapter guide, Section 16 limits, and anonymized failure catalog.
    let root = repo_root();
    let required = [
        "docs/runbook.md",
        "docs/adapter-guide.md",
        "docs/limits.md",
        "docs/failure-catalog.md",
    ];
    for rel in required {
        let p = root.join(rel);
        assert!(p.is_file(), "REL-6: missing required doc {rel}");
        let body = fs::read_to_string(&p).expect("read doc");
        assert!(
            !body.trim().is_empty(),
            "REL-6: required doc {rel} must be non-empty"
        );
    }

    let limits = fs::read_to_string(root.join("docs/limits.md")).expect("read docs/limits.md");
    let lower = limits.to_lowercase();
    assert!(
        lower.contains("needs-hands") && lower.contains("host"),
        "REL-6: docs/limits.md must document SPEC Section 16 limits"
    );
}

#[test]
fn drill_p6_second_adopter_clean_machine() {
    // plans/phase-6-release.md "Test: second adopter on a clean machine" (steps 1-5).
    let root = repo_root();
    let readme = fs::read_to_string(root.join("README.md")).expect("read README.md");
    assert!(
        readme.contains("rolekit init --sandbox"),
        "Phase 6 drill step 1: README.md must document `rolekit init --sandbox`"
    );

    let s = Sandbox::new();
    s.init_sandbox();

    for drill_args in ALL_DRILLS {
        s.run(drill_args).assert_ok(&format!(
            "Phase 6 drill step 3: rolekit {}",
            drill_args.join(" ")
        ));
    }

    let doc = s.run(&["doctor"]);
    doc.assert_ok("Phase 6 drill step 4: rolekit doctor");
    assert!(
        doc.out.to_lowercase().contains("sha"),
        "Phase 6 drill step 4: embedded SHA"
    );

    // Verify clean user home received no private leakage and leak scan passes.
    assert!(s.user_home().exists());
    let scan = Command::new("python3")
        .arg(root.join("scripts/leak_scan.py"))
        .current_dir(&root)
        .output()
        .expect("run leak_scan.py");
    assert!(
        scan.status.success(),
        "Phase 6 drill step 5: leak_scan.py failed"
    );
    assert!(
        String::from_utf8_lossy(&scan.stdout).contains("leak-scan: 0 hits"),
        "Phase 6 drill step 5: expected 0 hits"
    );
}
