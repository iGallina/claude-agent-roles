//! Council round 4, lane 8: public release, docs, build `--roster`, and `rel_04` (P-8, P-9, P-10,
//! G-12, F-19, F-09).
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn read(rel: &str) -> String {
    fs::read_to_string(root().join(rel)).unwrap_or_else(|e| panic!("read {rel}: {e}"))
}

/// Extract GitHub Actions `environment` names declared in a workflow YAML file.
fn workflow_environments(yml: &str) -> Vec<String> {
    let mut envs = Vec::new();
    let lines: Vec<&str> = yml.lines().collect();
    for (i, raw) in lines.iter().enumerate() {
        let trimmed = raw.trim();
        if trimmed.starts_with('#') {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("environment:") {
            let val = rest.split('#').next().unwrap_or("").trim();
            if !val.is_empty() {
                envs.push(val.trim_matches(['"', '\'']).to_string());
            } else if let Some(next) = lines.get(i + 1) {
                let nt = next.trim();
                if let Some(nrest) = nt.strip_prefix("name:") {
                    let nval = nrest.split('#').next().unwrap_or("").trim();
                    if !nval.is_empty() {
                        envs.push(nval.trim_matches(['"', '\'']).to_string());
                    }
                }
            }
        }
    }
    envs
}

/// Extract finding IDs (`F-nn[a-z]?`, `N-nn[a-z]?`, `G-nn[a-z]?`, `P-n`) bounded by
/// non-identifier characters.
fn extract_finding_ids(text: &str) -> BTreeSet<String> {
    let b = text.as_bytes();
    let mut ids = BTreeSet::new();
    let mut i = 0;
    while i + 2 < b.len() {
        let is_prefix = matches!(b[i], b'F' | b'N' | b'G' | b'P');
        let prev_ok = i == 0 || (!b[i - 1].is_ascii_alphanumeric() && b[i - 1] != b'_');
        if is_prefix && prev_ok && b[i + 1] == b'-' && b[i + 2].is_ascii_digit() {
            let mut j = i + 2;
            while j < b.len() && b[j].is_ascii_digit() {
                j += 1;
            }
            if j < b.len() && b[j].is_ascii_lowercase() {
                j += 1;
            }
            let next_ok = j == b.len() || (!b[j].is_ascii_alphanumeric() && b[j] != b'_');
            if next_ok {
                ids.insert(text[i..j].to_string());
                i = j;
                continue;
            }
        }
        i += 1;
    }
    ids
}

fn collect_files(dir: &Path, out: &mut Vec<PathBuf>) {
    if !dir.exists() {
        return;
    }
    for entry in fs::read_dir(dir).unwrap() {
        let p = entry.unwrap().path();
        if p.is_dir() {
            collect_files(&p, out);
        } else if p.is_file() {
            out.push(p);
        }
    }
}

/// P-8: `release.yml` names no GitHub environment that `docs/runbook.md` does not describe,
/// keeps `--draft` as the publish gate, and `docs/runbook.md` says who approves a release and where.
#[test]
fn p8_release_workflow_environment_and_runbook_approval() {
    let wf = read(".github/workflows/release.yml");
    let runbook = read("docs/runbook.md");

    for env_name in workflow_environments(&wf) {
        let needle = format!("environment `{env_name}`");
        let alt = format!("`{env_name}` environment");
        assert!(
            runbook.contains(&needle) || runbook.contains(&alt),
            "P-8: release.yml names environment `{env_name}` without documenting it in docs/runbook.md"
        );
    }

    assert!(
        wf.contains("--draft"),
        "P-8: release.yml publish job must create a draft release (--draft)"
    );

    let sec7 = runbook
        .split("## 7. Release")
        .nth(1)
        .expect("P-8: docs/runbook.md must contain `## 7. Release`");
    let lower = sec7.to_lowercase();
    assert!(
        lower.contains("owner"),
        "P-8: docs/runbook.md Section 7 must state who approves/publishes a release:\n{sec7}"
    );
    assert!(
        lower.contains("github releases") && lower.contains("draft"),
        "P-8: docs/runbook.md Section 7 must state where the owner publishes the draft release (GitHub Releases):\n{sec7}"
    );
}

/// P-9 (D10): `docs/finding-ids.md` exists and defines every internal finding id (`F-nn`, `N-nn`)
/// referenced in `src/`, `hooks/`, and `tests/`.
#[test]
fn p9_finding_ids_index_covers_every_id_in_code() {
    let index_path = root().join("docs/finding-ids.md");
    assert!(
        index_path.is_file(),
        "P-9: docs/finding-ids.md must exist (D10)"
    );
    let index_text = fs::read_to_string(&index_path).expect("read docs/finding-ids.md");

    // Parse indexed IDs from markdown table rows: `| F-01 | description |`
    let mut indexed = BTreeSet::new();
    for line in index_text.lines() {
        let t = line.trim();
        if !t.starts_with('|') {
            continue;
        }
        let cols: Vec<&str> = t.split('|').map(str::trim).collect();
        if cols.len() >= 4 {
            let id = cols[1].trim_matches('`');
            let desc = cols[2];
            if !id.is_empty()
                && !desc.is_empty()
                && !id.chars().all(|c| c == '-')
                && !id.eq_ignore_ascii_case("id")
            {
                indexed.insert(id.to_string());
            }
        }
    }

    let mut files = Vec::new();
    for rel in [
        "crates/rolekit/src",
        "crates/rolekit-door/src",
        "hooks",
        "crates/rolekit/tests",
        "crates/rolekit-door/tests",
    ] {
        collect_files(&root().join(rel), &mut files);
    }

    let mut missing = Vec::new();
    let mut seen = BTreeSet::new();
    for p in files {
        let text = fs::read_to_string(&p).unwrap_or_default();
        for id in extract_finding_ids(&text) {
            if seen.insert(id.clone()) && !indexed.contains(&id) {
                missing.push(format!("{id} (e.g. {})", p.display()));
            }
        }
    }
    assert!(
        missing.is_empty(),
        "P-9: docs/finding-ids.md is missing {} id(s):\n{}",
        missing.len(),
        missing.join("\n")
    );
}

/// P-10 (D10): `plans/review-findings.md` uses only generic aliases `reviewer A|B|C` on its
/// format line, section headings, and every item's `(source: ...)` tag.
#[test]
fn p10_review_findings_uses_generic_reviewer_aliases() {
    let text = read("plans/review-findings.md");
    assert!(
        text.contains("(source: reviewer A|B|C)"),
        "P-10: format line must specify `(source: reviewer A|B|C)`"
    );

    let headings: Vec<&str> = text.lines().filter(|l| l.starts_with("## ")).collect();
    assert_eq!(
        headings.len(),
        3,
        "P-10: expected 3 reviewer sections, got {headings:?}"
    );
    for (h, want) in headings
        .iter()
        .zip(["## Reviewer A", "## Reviewer B", "## Reviewer C"])
    {
        assert!(
            h.starts_with(want),
            "P-10: section heading `{h}` must start with `{want}`"
        );
    }

    let allowed = [
        "(source: reviewer A)",
        "(source: reviewer B)",
        "(source: reviewer C)",
    ];
    let mut seen = BTreeSet::new();
    for line in text.lines().filter(|l| l.starts_with("- [")) {
        let matched = allowed.iter().find(|tag| line.ends_with(**tag));
        assert!(
            matched.is_some(),
            "P-10: finding line must end with one of {allowed:?}:\n{line}"
        );
        seen.insert(*matched.unwrap());
    }
    assert_eq!(
        seen.len(),
        3,
        "P-10: expected all three reviewer aliases in findings, saw {seen:?}"
    );
}

/// G-12 and C-A-7c: `docs/failure-catalog.md` row 11 names all three offline adapters (`fake`,
/// `cli`, `paseo` replay); `docs/limits.md` names `delegate` beside `spawn`.
#[test]
fn g12_failure_catalog_and_limits_docs_match_spec() {
    let catalog = read("docs/failure-catalog.md");
    let row11 = catalog
        .lines()
        .find(|l| l.trim_start().starts_with("| 11 |"))
        .expect("G-12: docs/failure-catalog.md must contain row 11");
    for adapter in ["`fake`", "`cli`", "`paseo`"] {
        assert!(
            row11.contains(adapter),
            "G-12: docs/failure-catalog.md row 11 must name {adapter} (GEN-2):\n{row11}"
        );
    }

    let limits = read("docs/limits.md");
    let write_lock = limits
        .split("### Write lock")
        .nth(1)
        .expect("docs/limits.md must contain `### Write lock` section");
    assert!(
        write_lock.contains("spawn") && write_lock.contains("delegate"),
        "docs/limits.md Write lock section must name `delegate` beside `spawn`:\n{write_lock}"
    );
}

/// F-19: `rolekit build --roster custom.json` applies a changed model (and thinking) from the
/// roster to generated `.claude/agents/*.md`, `paseo/*.md`, and `PROTOCOL.md`.
#[test]
fn f19_build_roster_applies_changed_model_to_prompts_and_protocol() {
    let tmp = tempfile::tempdir().unwrap();
    let mut solo: serde_json::Value = serde_json::from_str(&read("presets/solo.json")).unwrap();
    solo["roles"]["task-worker"]["model"] = serde_json::json!("claude-haiku-5-5");
    solo["roles"]["task-worker"]["options"] = serde_json::json!({ "thinking": "low" });
    solo["roles"]["owner-desk"]["model"] = serde_json::json!("claude-opus-5-5");

    let roster_path = tmp.path().join("custom.json");
    fs::write(&roster_path, serde_json::to_string_pretty(&solo).unwrap()).unwrap();
    let out_dir = tmp.path().join("out");

    let res = Command::new(env!("CARGO_BIN_EXE_rolekit"))
        .args([
            "build",
            "--roster",
            roster_path.to_str().unwrap(),
            "--out",
            out_dir.to_str().unwrap(),
        ])
        .current_dir(tmp.path())
        .env_remove("ROLEKIT_HOME")
        .output()
        .expect("run rolekit build --roster");
    let stdout = String::from_utf8_lossy(&res.stdout);
    let stderr = String::from_utf8_lossy(&res.stderr);
    assert_eq!(
        res.status.code(),
        Some(0),
        "F-19: rolekit build --roster failed:\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );

    let claude_prompt = fs::read_to_string(out_dir.join(".claude/agents/task-worker.md")).unwrap();
    assert!(
        claude_prompt.contains("model: claude-haiku-5-5"),
        "F-19: .claude/agents/task-worker.md must use custom model:\n{claude_prompt}"
    );
    assert!(
        claude_prompt.contains("effort: low"),
        "F-19: .claude/agents/task-worker.md must use custom thinking:\n{claude_prompt}"
    );
    assert!(
        !claude_prompt.contains("model: claude-sonnet-5-5"),
        "F-19: old model must not remain in .claude/agents/task-worker.md:\n{claude_prompt}"
    );

    let paseo_prompt = fs::read_to_string(out_dir.join("paseo/task-worker.md")).unwrap();
    assert!(
        paseo_prompt.contains("model: claude-haiku-5-5"),
        "F-19: paseo/task-worker.md must use custom model:\n{paseo_prompt}"
    );
    assert!(
        paseo_prompt.contains("thinkingOptionId: low"),
        "F-19: paseo/task-worker.md must use custom thinking:\n{paseo_prompt}"
    );

    let protocol = fs::read_to_string(out_dir.join("PROTOCOL.md")).unwrap();
    let worker_row = protocol
        .lines()
        .find(|l| l.contains("`task-worker`"))
        .expect("F-19: PROTOCOL.md must contain task-worker row");
    assert!(
        worker_row.contains("`claude-haiku-5-5`") && worker_row.contains("`low`"),
        "F-19: PROTOCOL.md task-worker row must reflect custom model/thinking:\n{worker_row}"
    );
    let owner_row = protocol
        .lines()
        .find(|l| l.contains("`owner-desk`"))
        .expect("F-19: PROTOCOL.md must contain owner-desk row");
    assert!(
        owner_row.contains("`claude-opus-5-5`"),
        "F-19: PROTOCOL.md owner-desk row must reflect custom model:\n{owner_row}"
    );

    let check = Command::new(env!("CARGO_BIN_EXE_rolekit"))
        .args([
            "build",
            "--check",
            "--roster",
            roster_path.to_str().unwrap(),
            "--out",
            out_dir.to_str().unwrap(),
        ])
        .current_dir(tmp.path())
        .env_remove("ROLEKIT_HOME")
        .output()
        .expect("run rolekit build --check --roster");
    assert_eq!(
        check.status.code(),
        Some(0),
        "F-19: rolekit build --check --roster must pass after build:\n{}",
        String::from_utf8_lossy(&check.stderr)
    );
}

/// F-09 (`rel_04`): `rolekit doctor` prints an explicit `release: working tree` or `release: tag`
/// line, and `c_p6_release.rs` `rel_04` asserts that value instead of the bare word `"release"`.
#[test]
fn f09_rel04_asserts_working_tree_or_tag_not_word_release() {
    let home = tempfile::tempdir().unwrap();
    let init = Command::new(env!("CARGO_BIN_EXE_rolekit"))
        .args(["init", "--sandbox"])
        .env("ROLEKIT_HOME", home.path())
        .output()
        .expect("init --sandbox");
    assert_eq!(init.status.code(), Some(0));

    let doc = Command::new(env!("CARGO_BIN_EXE_rolekit"))
        .args(["doctor"])
        .env("ROLEKIT_HOME", home.path())
        .output()
        .expect("rolekit doctor");
    assert_eq!(doc.status.code(), Some(0));
    let out = String::from_utf8_lossy(&doc.stdout);
    let rel_line = out
        .lines()
        .find(|l| l.starts_with("release:"))
        .unwrap_or_else(|| panic!("REL-4: doctor output lacks `release:` line:\n{out}"));
    assert!(
        rel_line.contains("working tree") || rel_line.starts_with("release: tag "),
        "REL-4: doctor must print working tree or tag:\n{rel_line}"
    );

    let accept_src = read("crates/rolekit/tests/accept/c_p6_release.rs");
    let rel04_body = accept_src
        .split("fn rel_04_release_workflow_and_doctor_flags_working_tree_vs_tag")
        .nth(1)
        .and_then(|s| s.split("\n#[test]").next())
        .expect("rel_04 test function in c_p6_release.rs");
    assert!(
        !rel04_body.contains("lower.contains(\"release\")"),
        "F-09: rel_04 must not pass on the bare word \"release\":\n{rel04_body}"
    );
}
