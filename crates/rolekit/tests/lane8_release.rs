//! Council lane 8: the release workflow (F-16), the docs that run (F-17, F-18), the second-adopter
//! script (F-20).
use std::path::{Path, PathBuf};
use std::process::Command;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn read(rel: &str) -> String {
    std::fs::read_to_string(root().join(rel)).unwrap()
}

/// The text of one job of a workflow file: from `  <job>:` to the next two-space key.
fn job(yml: &str, name: &str) -> String {
    let head = format!("\n  {name}:\n");
    let a = yml.find(&head).unwrap_or_else(|| panic!("no job {name}"));
    let rest = &yml[a + head.len()..];
    let end = rest
        .lines()
        .position(|l| l.starts_with("  ") && !l.starts_with("   ") && l.trim_end().ends_with(':'))
        .map(|n| {
            rest.lines()
                .take(n)
                .map(|l| format!("{l}\n"))
                .collect::<String>()
        })
        .unwrap_or_else(|| rest.to_string());
    format!("{head}{end}")
}

#[test]
fn f16_release_workflow_is_runnable_and_gated() {
    let y = read(".github/workflows/release.yml");
    assert!(!y.contains("macos-13"), "macos-13 is retired");
    assert!(
        y.contains("path: rolekit-*.tar.gz*"),
        "upload only the archives"
    );
    let publish = job(&y, "publish");
    assert!(
        publish.contains("environment:") || publish.contains("--draft"),
        "publish needs an owner gate:\n{publish}"
    );
    assert!(
        publish.contains("contents: write"),
        "publish writes the release"
    );
    for other in ["gate", "build"] {
        assert!(
            !job(&y, other).contains("contents: write"),
            "{other} must not write contents"
        );
    }
    let top = y.split("\njobs:").next().unwrap();
    assert!(
        !top.contains("contents: write"),
        "top-level permissions are read-only"
    );
}

/// The `sh` code blocks of a markdown file.
fn blocks(md: &str) -> Vec<String> {
    let mut out = vec![];
    let mut cur: Option<String> = None;
    for l in md.lines() {
        match (&mut cur, l.trim_start()) {
            (None, t) if t.starts_with("```sh") => cur = Some(String::new()),
            (Some(_), t) if t.starts_with("```") => out.push(cur.take().unwrap()),
            (Some(b), _) => {
                b.push_str(l);
                b.push('\n')
            }
            _ => {}
        }
    }
    out
}

/// Backtick spans that are one `rolekit` command line.
fn spans(md: &str) -> Vec<String> {
    let mut out = vec![];
    for l in md.lines() {
        for (i, part) in l.split('`').enumerate() {
            if i % 2 == 1
                && part.starts_with("rolekit ")
                && !part.contains(['<', '[', '|'])
                && !part.contains("--version")
                && (part != "rolekit build")
            {
                out.push(part.to_string());
            }
        }
    }
    out
}

fn bin_dir() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_rolekit"), d.path().join("rolekit")).unwrap();
    d
}

fn sh(script: &str, bin: &Path, home: Option<&Path>) -> (i32, String) {
    let mut c = Command::new("sh");
    c.arg("-e")
        .arg("-c")
        .arg(script)
        .current_dir(root())
        .env_clear()
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .env("HOME", bin);
    if let Some(h) = home {
        c.env("ROLEKIT_HOME", h);
    }
    let o = c.output().unwrap();
    (
        o.status.code().unwrap(),
        format!(
            "{}{}",
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        ),
    )
}

const DOCS: [&str; 3] = [
    "docs/runbook.md",
    "examples/two-roles/README.md",
    "examples/six-roles/README.md",
];

#[test]
fn f17_each_code_block_of_the_docs_runs_on_a_sandbox() {
    let bin = bin_dir();
    for doc in DOCS {
        for b in blocks(&read(doc)) {
            if b.contains("cargo ") {
                continue; // an install step, not a rolekit command
            }
            let (code, out) = sh(&b, bin.path(), None);
            assert_eq!(code, 0, "{doc}:\n{b}\n{out}");
        }
    }
}

#[test]
fn f17_each_command_line_of_the_docs_runs_on_a_sandbox_home() {
    let bin = bin_dir();
    for doc in DOCS
        .iter()
        .chain(["docs/limits.md", "docs/adapter-guide.md"].iter())
    {
        for line in spans(&read(doc)) {
            let home = tempfile::tempdir().unwrap();
            let (code, out) = sh(
                &format!("rolekit init --sandbox && {line}"),
                bin.path(),
                Some(home.path()),
            );
            assert_eq!(code, 0, "{doc}: `{line}`\n{out}");
        }
    }
}

#[test]
fn f17_example_keys_are_valid_role_keys() {
    for doc in [
        "examples/two-roles/README.md",
        "examples/six-roles/README.md",
    ] {
        for l in read(doc).lines().filter(|l| l.starts_with("Keys:")) {
            for k in l.split('`').skip(1).step_by(2) {
                assert!(rolekit::key::parse(k).is_ok(), "{doc}: {k}");
            }
        }
    }
}

#[test]
fn f18_adapter_guide_claims_no_more_than_the_runner_selects() {
    let g = read("docs/adapter-guide.md");
    for runner in [
        "ROLEKIT_RUNNER=fake",
        "ROLEKIT_RUNNER=cli",
        "ROLEKIT_RUNNER=paseo",
    ] {
        assert!(
            g.contains(runner),
            "adapter-guide.md must document {runner}"
        );
    }
    assert!(
        !g.contains("the live fleet does not select them yet"),
        "ROLEKIT_RUNNER selects fake, cli and paseo"
    );
    let r = read("docs/runbook.md");
    assert!(
        r.contains("1 000 creates") && r.contains("steps 1 to 8"),
        "desk-flood runs steps 1 to 8 including 1 000 creates"
    );
}

#[test]
fn f20_second_adopter_runs_both_conformance_drills() {
    let s = read("scripts/second_adopter.sh");
    for a in ["fake", "cli"] {
        assert!(
            s.contains(&format!("drill adapter --conformance {a}"))
                || s.contains(&format!("--conformance {a}")),
            "second_adopter.sh misses conformance {a}"
        );
    }
}

mod build {
    use super::*;

    /// REL-5 (F-08): `cargo test build::protocol_and_prompts_from_roster` selects this test.
    #[test]
    fn protocol_and_prompts_from_roster() {
        let out_dir = tempfile::tempdir().unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_rolekit"))
            .args(["build", "--out", out_dir.path().to_str().unwrap()])
            .current_dir(root())
            .env_remove("ROLEKIT_HOME")
            .output()
            .expect("run rolekit build --out");
        assert_eq!(
            out.status.code(),
            Some(0),
            "REL-5: rolekit build --out failed:\n{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(out_dir.path().join("PROTOCOL.md").is_file());
        for role in [
            "chief-of-staff",
            "account-manager",
            "project-manager",
            "personal-assistant",
            "task-worker",
            "researcher",
        ] {
            assert!(
                out_dir
                    .path()
                    .join(format!(".claude/agents/{role}.md"))
                    .is_file(),
                "missing .claude/agents/{role}.md"
            );
            assert!(
                out_dir.path().join(format!("paseo/{role}.md")).is_file(),
                "missing paseo/{role}.md"
            );
        }
        let check = Command::new(env!("CARGO_BIN_EXE_rolekit"))
            .args(["build", "--check"])
            .current_dir(root())
            .env_remove("ROLEKIT_HOME")
            .output()
            .expect("run rolekit build --check");
        assert_eq!(
            check.status.code(),
            Some(0),
            "REL-5: rolekit build --check failed:\n{}{}",
            String::from_utf8_lossy(&check.stdout),
            String::from_utf8_lossy(&check.stderr)
        );
    }
}
