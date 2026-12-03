use super::*;
use crate::state::Roster;

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// REL-5: the prompts equal the committed files; the PROTOCOL.md roster block equals the roster.
#[test]
fn protocol_and_prompts_from_roster() {
    let root = repo();
    let rendered = render_all(&root).unwrap();
    assert_eq!(rendered.len(), 13, "six roles x two formats + PROTOCOL.md");
    for (rel, text) in &rendered {
        let have = std::fs::read_to_string(root.join(rel)).unwrap();
        assert_eq!(&have, text, "{rel} is stale: run rolekit build");
    }
    let roles = load_roles(&root.join("roles")).unwrap();
    let p = &rendered["PROTOCOL.md"];
    for (n, r) in &roles {
        assert!(p.contains(&format!("`{n}`")), "{n} missing from the block");
        assert!(p.contains(r.f("title")));
    }
}

#[test]
fn protocol_render_is_idempotent_and_needs_markers() {
    let roles = load_roles(&repo().join("roles")).unwrap();
    let once = render_protocol(&format!("a\n{BEGIN}\nold\n{END}\nb\n"), &roles).unwrap();
    assert_eq!(render_protocol(&once, &roles).unwrap(), once);
    assert!(once.starts_with("a\n") && once.ends_with("\nb\n"));
    assert!(!once.contains("old"));
    assert_eq!(
        render_protocol("no markers", &roles).unwrap_err().code,
        DRIFT
    );
}

#[test]
fn rejects_bad_front_matter() {
    let ok = "---\nname: x\ntitle: X\ndescription: d\nmodel: claude-opus-5-5\nthinking: high\norder: 1\n---\nbody\n";
    assert!(parse(ok, "t").is_ok());
    for bad in [
        ok.replace("claude-opus-5-5", "gpt-9"),
        ok.replace("high", "huge"),
        ok.replace("order: 1", "order: x"),
        ok.replace("title: X\n", ""),
        ok.replacen("---\n", "", 1),
    ] {
        assert_eq!(parse(&bad, "t").err().map(|e| e.code), Some(DRIFT), "{bad}");
    }
}

#[test]
fn check_mode_flags_a_stale_file() {
    let d = tempfile::tempdir().unwrap();
    let root = repo();
    std::fs::create_dir_all(d.path().join("roles")).unwrap();
    for e in std::fs::read_dir(root.join("roles")).unwrap() {
        let e = e.unwrap();
        std::fs::copy(e.path(), d.path().join("roles").join(e.file_name())).unwrap();
    }
    std::fs::copy(root.join("PROTOCOL.md"), d.path().join("PROTOCOL.md")).unwrap();
    let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let r = a(&["--root", d.path().to_str().unwrap()]);
    assert_eq!(main(&[r.clone(), a(&["--check"])].concat()).unwrap(), ERR);
    assert_eq!(main(&r).unwrap(), OK);
    assert_eq!(main(&[r, a(&["--check"])].concat()).unwrap(), OK);
}

/// The copy embedded in the binary covers every role and equals the checkout output.
#[test]
fn embedded_sources_equal_the_checkout() {
    assert_eq!(render_embedded().unwrap(), render_all(&repo()).unwrap());
}

#[test]
fn init_preset_checks_the_roster_and_skips_without_the_flag() {
    let h = tempfile::tempdir().unwrap();
    let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    assert_eq!(
        init_preset(h.path(), &a(&["--sandbox"]), |_| Ok(0)).unwrap(),
        None
    );
    let six = repo().join("presets/six-roles.json");
    let args = a(&["--sandbox", "--preset", six.to_str().unwrap()]);
    let got = init_preset(h.path(), &args, |left| {
        assert_eq!(left, ["--sandbox"]);
        Ok(0)
    });
    assert_eq!(got.unwrap(), Some(0));
    assert!(h.path().join("roster.json").is_file());
    let bad = h.path().join("bad.json");
    std::fs::write(&bad, "{}").unwrap();
    let args = a(&["--preset", bad.to_str().unwrap()]);
    assert_eq!(
        init_preset(h.path(), &args, |_| Ok(0)).unwrap_err().code,
        DRIFT
    );
}

mod docs {
    use super::*;

    /// REL-6.
    #[test]
    fn required_files_exist() {
        let root = repo();
        for f in [
            "docs/runbook.md",
            "docs/adapter-guide.md",
            "docs/limits.md",
            "docs/failure-catalog.md",
            "presets/solo.json",
            "presets/six-roles.json",
            "examples/two-roles/roster.json",
            "examples/six-roles/roster.json",
            ".github/workflows/ci.yml",
            ".github/workflows/release.yml",
            "scripts/second_adopter.sh",
        ] {
            let p = root.join(f);
            assert!(p.is_file(), "{f} is missing");
            assert!(std::fs::metadata(&p).unwrap().len() > 20, "{f} is empty");
        }
    }

    /// The nine limits of SPEC Section 16 appear in docs/limits.md.
    #[test]
    fn limits_doc_names_each_limit() {
        let t = std::fs::read_to_string(repo().join("docs/limits.md")).unwrap();
        for k in [
            "strategy",
            "hands",
            "outward draft",
            "capacity",
            "one-way",
            "host OS",
            "external channels",
            "its own host",
            "tagged release",
        ] {
            assert!(
                t.to_lowercase().contains(&k.to_lowercase()),
                "limits.md lacks {k}"
            );
        }
    }

    /// REL-2: every preset and example roster loads as a roster.
    #[test]
    fn presets_and_examples_load() {
        let root = repo();
        for f in [
            "presets/solo.json",
            "presets/six-roles.json",
            "examples/two-roles/roster.json",
            "examples/six-roles/roster.json",
        ] {
            let t = std::fs::read_to_string(root.join(f)).unwrap();
            let r: Roster = serde_json::from_str(&t).unwrap_or_else(|e| panic!("{f}: {e}"));
            assert!(!r.roles.is_empty());
        }
        let six: Roster = serde_json::from_str(
            &std::fs::read_to_string(root.join("presets/six-roles.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(six.roles.len(), 6);
        assert_eq!(six.roles["account-manager"].area_required, Some(true));
        assert_eq!(six.roles["project-manager"].area_required, Some(true));
    }

    /// Anonymized: no home path, no host name, no real session id in docs, presets, examples.
    #[test]
    fn docs_carry_no_private_detail() {
        let root = repo();
        let uuid = |s: &str| {
            s.as_bytes().windows(36).any(|w| {
                w.iter().enumerate().all(|(i, c)| match i {
                    8 | 13 | 18 | 23 => *c == b'-',
                    _ => c.is_ascii_hexdigit(),
                })
            })
        };
        for dir in ["docs", "presets", "examples"] {
            let mut stack = vec![root.join(dir)];
            while let Some(d) = stack.pop() {
                for e in std::fs::read_dir(&d).unwrap() {
                    let p = e.unwrap().path();
                    if p.is_dir() {
                        stack.push(p);
                        continue;
                    }
                    let t = std::fs::read_to_string(&p).unwrap();
                    let (u, h) = (["/Us", "ers/"].concat(), ["/ho", "me/"].concat());
                    assert!(!t.contains(&u) && !t.contains(&h), "{p:?}: path");
                    assert!(!uuid(&t), "{p:?}: a real-looking session id");
                }
            }
        }
    }
}
