//! Council round 5, lane 5 (door crate): H-12 `git checkout`/`switch` remote-tracking and
//! `git branch -m`/`-C` protected-branch forms.
use rolekit_door::{check, CheckResult};

#[test]
fn h12_denies_protected_tracking_and_branch_rename_forms() {
    let denied: &[&[&str]] = &[
        &["checkout", "--track", "origin/main"],
        &["checkout", "-t", "origin/main"],
        &["checkout", "--track", "remotes/origin/main"],
        &["switch", "--track", "origin/main"],
        &["switch", "-t", "origin/main"],
        &["switch", "--", "main"],
        &["branch", "-m", "main", "old"],
        &["branch", "--move", "main", "old"],
        &["branch", "-mf", "feature-1", "feature-2"],
        &["branch", "-C", "feature", "main"],
    ];
    for args in denied {
        assert!(
            matches!(check("git", args), CheckResult::Deny { .. }),
            "H-12: expected Deny for git {args:?}"
        );
    }
}

#[test]
fn h12_allows_unprotected_tracking_and_branch_rename_forms() {
    let allowed: &[&[&str]] = &[
        &["checkout", "--track", "origin/feature-2"],
        &["checkout", "-t", "origin/feature-2"],
        &["checkout", "-t", "-b", "feature-2", "origin/main"],
        &["switch", "--track", "origin/feature-2"],
        &["switch", "--", "feature-2"],
        &["branch", "-m", "feature-1", "feature-2"],
        &["branch", "-c", "feature-1", "feature-2"],
    ];
    for args in allowed {
        assert_eq!(
            check("git", args),
            CheckResult::Allow,
            "H-12 control: expected Allow for git {args:?}"
        );
    }
}
