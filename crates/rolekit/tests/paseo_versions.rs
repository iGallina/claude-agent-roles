//! The Paseo version gate through the CLI and the roster.
mod common;

use common::{Box_, Run, T0};
use std::fs;
use std::os::unix::fs::PermissionsExt;

fn run(b: &Box_, version: &str, verb: &str) -> Run {
    let paseo = b.path().join("paseo-stub");
    fs::write(
        &paseo,
        format!(
            "#!/bin/sh\ncase \"$1\" in\n--version) echo 'paseo v{version}';;\nls|permit) echo '[]';;\n*) exit 1;;\nesac\n"
        ),
    )
    .unwrap();
    fs::set_permissions(&paseo, fs::Permissions::from_mode(0o700)).unwrap();
    b.run_at(
        T0,
        &[verb],
        &[
            ("ROLEKIT_RUNNER", "paseo"),
            ("ROLEKIT_PASEO_BIN", paseo.to_str().unwrap()),
        ],
    )
}

fn opt_in(b: &Box_, version: &str) {
    let path = b.path().join("roster.json");
    let mut roster: serde_json::Value =
        serde_json::from_str(include_str!("../../../presets/solo.json")).unwrap();
    roster["allow_untested_paseo_version"] = version.into();
    fs::write(path, roster.to_string()).unwrap();
}

#[test]
fn an_untested_version_requires_an_exact_opt_in() {
    let b = Box_::sandbox();
    let refused = run(&b, "0.22.9", "tick");
    assert_ne!(refused.code, 0);
    assert!(refused.err.contains("ADP-1"), "{}", refused.err);
    opt_in(&b, "0.22.8");
    let different = run(&b, "0.22.9", "tick");
    assert_ne!(different.code, 0);
    assert!(different.err.contains("ADP-1"), "{}", different.err);
}

#[test]
fn the_roster_can_opt_in_to_an_untested_version() {
    let b = Box_::sandbox();
    opt_in(&b, "0.22.9");
    let allowed = run(&b, "0.22.9", "tick");
    assert_eq!(allowed.code, 0, "{}{}", allowed.out, allowed.err);
}

#[test]
fn doctor_warns_only_when_using_an_untested_version() {
    let b = Box_::sandbox();
    opt_in(&b, "0.22.9");
    let doctor = run(&b, "0.22.9", "doctor");
    assert_eq!(doctor.code, 0, "{}{}", doctor.out, doctor.err);
    assert!(
        doctor.out.contains("WARNING: Paseo 0.22.9 is untested"),
        "{}",
        doctor.out
    );
    let tested = run(&b, "0.22.2", "doctor");
    assert_eq!(tested.code, 0, "{}{}", tested.out, tested.err);
    assert!(!tested.out.contains("untested"), "{}", tested.out);
}

#[test]
fn the_recorded_paseo_0_22_4_runs_without_an_opt_in() {
    let b = Box_::sandbox();
    let version = rolekit::adapters::paseo::fixture("0.22.4", "version.txt")
        .unwrap()
        .trim();
    let tick = run(&b, version, "tick");
    assert_eq!(tick.code, 0, "{}{}", tick.out, tick.err);
}
