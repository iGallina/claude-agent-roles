//! Round 2 Lane 1: public release, leak scanner hygiene, workflows, docs, and GEN-1 spec.
//! Drives the compiled `rolekit` binary and repository scripts offline.
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn read(rel: &str) -> String {
    fs::read_to_string(root().join(rel)).unwrap_or_else(|e| panic!("read {rel}: {e}"))
}

fn bin_dir() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_rolekit"), d.path().join("rolekit")).unwrap();
    d
}

fn python_bin() -> String {
    if let Ok(out) = Command::new("which").arg("python3").output()
        && out.status.success()
    {
        let p = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if !p.is_empty() {
            return p;
        }
    }
    "python3".to_string()
}

fn clean_path(bin: &Path) -> String {
    let py = python_bin();
    let py_dir = Path::new(&py)
        .parent()
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    if py_dir.is_empty() || py_dir == "/usr/bin" || py_dir == "/bin" {
        format!("{}:/usr/bin:/bin", bin.display())
    } else {
        format!("{}:{py_dir}:/usr/bin:/bin", bin.display())
    }
}

/// P-2: scripts/leak_scan.py and tests/test_leak.py ship no owner-specific term list,
/// and leak_scan.py reads an optional term file from a path outside the repo.
#[test]
fn p2_leak_scan_has_no_owner_term_list_and_reads_external_terms_file() {
    let scanner = read("scripts/leak_scan.py");
    let py_test = read("tests/test_leak.py");

    assert!(
        !scanner.contains("private tool name"),
        "P-2: scripts/leak_scan.py must not ship an owner-specific term pattern"
    );
    assert!(
        !py_test.contains("private tool name")
            && !py_test.contains("test_private_tool_names_are_flagged"),
        "P-2: tests/test_leak.py must not embed owner-specific tool names"
    );

    // Verify GENERIC keys in scripts/leak_scan.py contain only generic patterns.
    let keys_out = Command::new(python_bin())
        .arg("-c")
        .arg("import sys; sys.path.insert(0, 'scripts'); import leak_scan; print(','.join(sorted(leak_scan.GENERIC.keys())))")
        .current_dir(root())
        .output()
        .expect("inspect leak_scan.GENERIC");
    assert!(
        keys_out.status.success(),
        "inspect leak_scan.GENERIC failed: {}",
        String::from_utf8_lossy(&keys_out.stderr)
    );
    let keys = String::from_utf8_lossy(&keys_out.stdout).trim().to_string();
    assert_eq!(
        keys, "api key,email,home path,ipv4,phone,private key,slack token,tilde path,uuid",
        "P-2: GENERIC must contain only generic regex kinds"
    );

    // Optional external term file via --terms and LEAK_SCAN_TERMS.
    let target = tempfile::tempdir().unwrap();
    let terms_dir = tempfile::tempdir().unwrap();
    let terms_file = terms_dir.path().join("private-terms.txt");
    fs::write(&terms_file, "# comment line\n\nacme-secret-widget\n").unwrap();
    fs::write(target.path().join("clean.md"), "normal public text\n").unwrap();
    fs::write(
        target.path().join("leaky.md"),
        "mentions acme-secret-widget here\n",
    )
    .unwrap();

    let hit = Command::new(python_bin())
        .args([
            root().join("scripts/leak_scan.py").to_str().unwrap(),
            "--root",
            target.path().to_str().unwrap(),
            "--terms",
            terms_file.to_str().unwrap(),
        ])
        .output()
        .expect("run leak_scan.py --terms");
    let hit_stdout = String::from_utf8_lossy(&hit.stdout);
    let hit_stderr = String::from_utf8_lossy(&hit.stderr);
    assert_eq!(
        hit.status.code(),
        Some(1),
        "P-2: expected exit 1 on custom term hit\nstdout:\n{hit_stdout}\nstderr:\n{hit_stderr}"
    );
    assert!(
        hit_stdout.contains("leaky.md:1 custom term") && hit_stdout.contains("leak-scan: 1 hits"),
        "P-2: expected custom term hit without echoing term:\n{hit_stdout}"
    );
    assert!(
        !hit_stdout.contains("acme-secret-widget"),
        "P-2: scanner must never echo matched term text:\n{hit_stdout}"
    );

    // Same check via LEAK_SCAN_TERMS env var.
    let env_hit = Command::new(python_bin())
        .args([
            root().join("scripts/leak_scan.py").to_str().unwrap(),
            "--root",
            target.path().to_str().unwrap(),
        ])
        .env("LEAK_SCAN_TERMS", &terms_file)
        .output()
        .expect("run leak_scan.py with LEAK_SCAN_TERMS");
    assert_eq!(
        env_hit.status.code(),
        Some(1),
        "P-2: expected exit 1 via LEAK_SCAN_TERMS"
    );

    // Clean directory passes with external term file.
    fs::remove_file(target.path().join("leaky.md")).unwrap();
    let clean = Command::new(python_bin())
        .args([
            root().join("scripts/leak_scan.py").to_str().unwrap(),
            "--root",
            target.path().to_str().unwrap(),
            "--terms",
            terms_file.to_str().unwrap(),
        ])
        .output()
        .expect("run leak_scan.py clean");
    assert_eq!(
        clean.status.code(),
        Some(0),
        "P-2: expected exit 0 on clean dir: {}{}",
        String::from_utf8_lossy(&clean.stdout),
        String::from_utf8_lossy(&clean.stderr)
    );
    assert!(String::from_utf8_lossy(&clean.stdout).contains("leak-scan: 0 hits"));

    // Term file inside the scanned repository must be refused.
    let inside = target.path().join("terms.txt");
    fs::write(&inside, "acme-secret-widget\n").unwrap();
    let refused = Command::new(python_bin())
        .args([
            root().join("scripts/leak_scan.py").to_str().unwrap(),
            "--root",
            target.path().to_str().unwrap(),
            "--terms",
            inside.to_str().unwrap(),
        ])
        .output()
        .expect("run leak_scan.py with inside term file");
    assert!(
        !refused.status.success(),
        "P-2: term file inside the repo root must be refused"
    );

    // Missing term file fails closed.
    let missing = Command::new(python_bin())
        .args([
            root().join("scripts/leak_scan.py").to_str().unwrap(),
            "--root",
            target.path().to_str().unwrap(),
            "--terms",
            terms_dir
                .path()
                .join("does-not-exist.txt")
                .to_str()
                .unwrap(),
        ])
        .output()
        .expect("run leak_scan.py with missing term file");
    assert!(
        !missing.status.success(),
        "P-2: missing term file must fail closed"
    );
}

/// P-3: plans/ contains zero private shim names and zero internal review filenames.
#[test]
fn p3_plans_contain_no_private_shim_or_internal_review_names() {
    let plans_dir = root().join("plans");
    for entry in fs::read_dir(&plans_dir).unwrap() {
        let p = entry.unwrap().path();
        if !p.is_file() {
            continue;
        }
        let text = fs::read_to_string(&p).unwrap();
        let lower = text.to_lowercase();
        assert!(
            !lower.contains("council-"),
            "P-3: internal review file name found in {}",
            p.display()
        );
        // Reject any backticked `*-run` private shim command name in plans/.
        for (i, span) in text.split('`').enumerate() {
            if i % 2 == 1
                && span.ends_with("-run")
                && span
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c == '-' || c.is_ascii_digit())
            {
                panic!(
                    "P-3: private shim name `{span}` still present in {}",
                    p.display()
                );
            }
        }
    }
}

/// Extract named jobs from a GitHub Actions workflow file.
fn workflow_jobs(yml: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let Some((_, jobs_body)) = yml.split_once("\njobs:\n") else {
        return out;
    };
    let mut current: Option<(String, String)> = None;
    for line in jobs_body.lines() {
        if line.starts_with("  ") && !line.starts_with("   ") && line.trim_end().ends_with(':') {
            if let Some(prev) = current.take() {
                out.push(prev);
            }
            let name = line.trim().trim_end_matches(':').to_string();
            current = Some((name, String::new()));
        } else if let Some((_, ref mut body)) = current {
            body.push_str(line);
            body.push('\n');
        }
    }
    if let Some(prev) = current {
        out.push(prev);
    }
    out
}

/// P-4: every workflow job that runs `cargo clippy` installs `components: clippy`
/// on its `dtolnay/rust-toolchain` step.
#[test]
fn p4_workflows_install_clippy_component_for_every_clippy_job() {
    for rel in [".github/workflows/ci.yml", ".github/workflows/release.yml"] {
        let yml = read(rel);
        let jobs = workflow_jobs(&yml);
        assert!(!jobs.is_empty(), "P-4: no jobs parsed in {rel}");
        for (name, body) in jobs {
            if !body.contains("cargo clippy") {
                continue;
            }
            let mut lines = body.lines().peekable();
            let mut found_toolchain = false;
            let mut has_clippy_component = false;
            while let Some(line) = lines.next() {
                if line.contains("dtolnay/rust-toolchain") {
                    found_toolchain = true;
                    while let Some(&next) = lines.peek() {
                        if next.trim_start().starts_with("- ") {
                            break;
                        }
                        let next_line = lines.next().unwrap();
                        if next_line.contains("components:") && next_line.contains("clippy") {
                            has_clippy_component = true;
                        }
                    }
                }
            }
            assert!(
                found_toolchain && has_clippy_component,
                "P-4: {rel} job `{name}` runs `cargo clippy` without `components: clippy` on dtolnay/rust-toolchain:\n{body}"
            );
        }
    }
}

/// Extract executable commands from `docs/runbook.md` in document order (starting at Section 1).
fn runbook_commands_in_order(md: &str) -> Vec<String> {
    let mut cmds = Vec::new();
    let mut started = false;
    let mut in_sh = false;
    let mut sh_buf = String::new();
    for line in md.lines() {
        let trimmed = line.trim_start();
        if !started {
            if trimmed.starts_with("## ") {
                started = true;
            } else {
                continue;
            }
        }
        if !in_sh && trimmed.starts_with("```sh") {
            in_sh = true;
            sh_buf.clear();
            continue;
        }
        if in_sh {
            if trimmed.starts_with("```") {
                in_sh = false;
                if !sh_buf.contains("cargo ") && !sh_buf.trim().is_empty() {
                    cmds.push(sh_buf.trim().to_string());
                }
                sh_buf.clear();
            } else {
                sh_buf.push_str(line);
                sh_buf.push('\n');
            }
            continue;
        }
        for (i, span) in line.split('`').enumerate() {
            if i % 2 != 1 {
                continue;
            }
            if span.starts_with("ROLEKIT_HOME=")
                || (span.starts_with("rolekit ")
                    && !span.contains(['<', '[', '|'])
                    && span != "rolekit build")
            {
                cmds.push(span.to_string());
            }
        }
    }
    cmds
}

/// P-5: running every command in `docs/runbook.md` in document order on a clean shell
/// (starting with ROLEKIT_HOME unset) succeeds with exit 0.
#[test]
fn p5_runbook_commands_succeed_in_order_on_clean_shell() {
    let md = read("docs/runbook.md");
    let cmds = runbook_commands_in_order(&md);
    assert!(
        cmds.iter().any(|c| c.contains("rolekit doctor")),
        "P-5: runbook must still include `rolekit doctor`"
    );
    assert!(
        cmds.iter().any(|c| c.contains("rolekit init --sandbox")),
        "P-5: runbook must include `rolekit init --sandbox`"
    );

    let bin = bin_dir();
    let script = cmds.join("\n");
    let out = Command::new("sh")
        .arg("-e")
        .arg("-c")
        .arg(&script)
        .current_dir(root())
        .env_clear()
        .env("PATH", clean_path(bin.path()))
        .env("HOME", bin.path())
        .output()
        .expect("run runbook commands in order");
    assert_eq!(
        out.status.code(),
        Some(0),
        "P-5: runbook commands failed when executed in order on a clean shell.\nScript:\n{script}\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

/// P-6: docs match runtime behavior for `desk-flood` (steps 1 to 8) and `ROLEKIT_RUNNER` (`fake`, `cli`, `paseo`).
#[test]
fn p6_docs_match_desk_flood_steps_and_runner_selection() {
    let runbook = read("docs/runbook.md");
    let flood_line = runbook
        .lines()
        .find(|l| l.contains("rolekit drill desk-flood"))
        .expect("P-6: desk-flood row missing in docs/runbook.md");
    assert!(
        !flood_line.contains("steps 6 to 8") && flood_line.contains("steps 1 to 8"),
        "P-6: docs/runbook.md desk-flood row must document steps 1 to 8, got:\n{flood_line}"
    );

    let guide = read("docs/adapter-guide.md");
    assert!(
        !guide.contains("the live fleet does not select them yet")
            && !guide.contains("run only inside the adapter drill"),
        "P-6: docs/adapter-guide.md still claims ROLEKIT_RUNNER selects fake only:\n{guide}"
    );
    for runner in [
        "ROLEKIT_RUNNER=fake",
        "ROLEKIT_RUNNER=cli",
        "ROLEKIT_RUNNER=paseo",
    ] {
        assert!(
            guide.contains(runner),
            "P-6: docs/adapter-guide.md must document `{runner}`"
        );
    }

    // Prove the binary accepts fake and cli in sandbox and rejects unknown runners.
    let home = tempfile::tempdir().unwrap();
    let init = Command::new(env!("CARGO_BIN_EXE_rolekit"))
        .args(["init", "--sandbox"])
        .env("ROLEKIT_HOME", home.path())
        .output()
        .unwrap();
    assert!(init.status.success());

    for runner in ["fake", "cli"] {
        let out = Command::new(env!("CARGO_BIN_EXE_rolekit"))
            .arg("doctor")
            .env("ROLEKIT_HOME", home.path())
            .env("ROLEKIT_RUNNER", runner)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "P-6: doctor with ROLEKIT_RUNNER={runner} failed: {}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }

    let bad = Command::new(env!("CARGO_BIN_EXE_rolekit"))
        .arg("doctor")
        .env("ROLEKIT_HOME", home.path())
        .env("ROLEKIT_RUNNER", "unknown-runner")
        .output()
        .unwrap();
    assert!(!bad.status.success(), "unknown ROLEKIT_RUNNER must fail");
}

/// Extract `sh` code blocks from markdown.
fn sh_blocks(md: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur: Option<String> = None;
    for l in md.lines() {
        match (&mut cur, l.trim_start()) {
            (None, t) if t.starts_with("```sh") => cur = Some(String::new()),
            (Some(_), t) if t.starts_with("```") => out.push(cur.take().unwrap()),
            (Some(b), _) => {
                b.push_str(l);
                b.push('\n');
            }
            _ => {}
        }
    }
    out
}

/// P-7: README quickstart and runbook document `pool upsert`, and running `spawn --role task-worker+x`
/// after the quickstart's `pool upsert` line exits 0.
#[test]
fn p7_quickstart_and_runbook_include_pool_upsert_and_spawn_succeeds() {
    let readme = read("README.md");
    let runbook = read("docs/runbook.md");

    assert!(
        readme.contains("rolekit pool upsert"),
        "P-7: README.md quickstart must include `rolekit pool upsert`"
    );
    assert!(
        runbook.contains("rolekit pool upsert"),
        "P-7: docs/runbook.md must include `rolekit pool upsert`"
    );

    let quickstart = sh_blocks(&readme)
        .into_iter()
        .find(|b| b.contains("rolekit init --sandbox"))
        .expect("P-7: README.md quickstart sh block not found");
    assert!(
        quickstart.contains("rolekit pool upsert"),
        "P-7: README quickstart sh block must contain `rolekit pool upsert`:\n{quickstart}"
    );
    assert!(
        quickstart.contains("rolekit spawn --role task-worker+x"),
        "P-7: README quickstart sh block must contain `rolekit spawn --role task-worker+x`:\n{quickstart}"
    );

    // Run every command of the quickstart up through `spawn --role task-worker+x` (and the rest)
    // in a clean shell using the compiled binary.
    let bin = bin_dir();
    let script: String = quickstart
        .lines()
        .filter(|l| !l.contains("second_adopter.sh"))
        .map(|l| format!("{l}\n"))
        .collect();
    let out = Command::new("sh")
        .arg("-e")
        .arg("-c")
        .arg(&script)
        .current_dir(root())
        .env_clear()
        .env("PATH", clean_path(bin.path()))
        .env("HOME", bin.path())
        .output()
        .expect("run README quickstart");
    assert_eq!(
        out.status.code(),
        Some(0),
        "P-7: README quickstart failed.\nScript:\n{script}\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("spawned task-worker+x"),
        "P-7: quickstart must spawn task-worker+x:\n{}",
        String::from_utf8_lossy(&out.stdout)
    );
}

/// F-15 (D3): `env -u ROLEKIT_HOME rolekit build --out <tmp>` exits 0 and SPEC.md GEN-1 exempts `build`.
#[test]
fn f15_build_runs_without_rolekit_home_and_spec_exempts_build() {
    let out_dir = tempfile::tempdir().unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_rolekit"))
        .args(["build", "--out", out_dir.path().to_str().unwrap()])
        .current_dir(root())
        .env_remove("ROLEKIT_HOME")
        .output()
        .expect("run rolekit build --out without ROLEKIT_HOME");
    assert_eq!(
        out.status.code(),
        Some(0),
        "F-15: rolekit build --out must exit 0 with ROLEKIT_HOME unset:\n{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        out_dir.path().join("PROTOCOL.md").is_file(),
        "F-15: build --out must write PROTOCOL.md"
    );

    let spec = read("SPEC.md");
    let gen1 = spec
        .lines()
        .find(|l| l.starts_with("| GEN-1 |"))
        .expect("F-15: GEN-1 row not found in SPEC.md");
    assert!(
        gen1.contains("except `help`, `version` and `build`")
            || gen1.contains("except `help`, `version`, and `build`"),
        "F-15 (D3): SPEC.md GEN-1 must exempt `build` alongside `help` and `version`, got:\n{gen1}"
    );
}
