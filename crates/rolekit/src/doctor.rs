//! `rolekit doctor` and `rolekit status` (`ADP-4`, `ADP-5`, `DSK-32`). The report prints each
//! capability level, the installed SHA against the repository head, each lease with no session,
//! each session with no lease, the literal session ids outside the lease store (a count and the
//! file, never the id), and the desk count with its oldest age. It prints no literal session id.
use crate::adapters::{Capabilities, Level, VERBS};
use crate::error::{ERR, Res, USAGE, fail};
use crate::key;
use std::path::Path;

/// The lease store and the adapter files hold session ids by design. Every other file under the
/// home must hold none.
const ID_HOMES: [&str; 3] = ["assignments.json", "fake-runner.json", "cli-adapter.json"];

/// One lease, with the id of its holder if it has one. The id is read, never printed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeaseRow {
    pub role_key: String,
    pub holder: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct DeskStat {
    pub open: usize,
    pub oldest_age_secs: Option<u64>,
    pub overdue: usize,
}

/// The counters of the Field names table. Zero until the desk module feeds them.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Counters {
    pub reached_owner_7d: u64,
    pub closed_by_owner_7d: u64,
    pub defects: u64,
    pub misses: u64,
    pub hops_per_ask: f64,
    pub two_way_reached_owner: u64,
}

pub struct Input {
    pub caps: Capabilities,
    pub installed_sha: String,
    pub head_sha: Option<String>,
    pub leases: Vec<LeaseRow>,
    /// Ids of the live sessions.
    pub live: Vec<String>,
    pub desk: DeskStat,
    /// Files under the home with a literal session id outside the lease store: (name, count).
    pub stray_ids: Vec<(String, usize)>,
    /// Octal mode of the aggregate store file, when it exists.
    pub store_mode: Option<u32>,
}

/// The only sentence that claims anything about control (`ADP-5`).
pub const CLAIM: &str = "rolekit controls only what passes through rolekit.";

/// Does `s` hold a session-id-shaped token (8-4-4-4-12 hex)?
pub fn contains_session_id(s: &str) -> bool {
    count_ids(s) > 0
}

fn count_ids(text: &str) -> usize {
    let b = text.as_bytes();
    let mut n = 0;
    let mut i = 0;
    while i + 36 <= b.len() {
        if text.is_char_boundary(i)
            && text.is_char_boundary(i + 36)
            && key::is_agent_id(&text[i..i + 36])
        {
            n += 1;
            i += 36;
        } else {
            i += 1;
        }
    }
    n
}

fn age(secs: u64) -> String {
    match secs {
        s if s < 3600 => format!("{}m", s / 60),
        s if s < 86_400 => format!("{}h", s / 3600),
        s => format!("{}d", s / 86_400),
    }
}

pub fn render(i: &Input) -> String {
    let mut o = String::new();
    o.push_str(&format!(
        "adapter: {} (pinned runner version {})\n",
        i.caps.adapter, i.caps.runner_version
    ));
    for v in VERBS {
        o.push_str(&format!("  {:<8}{}\n", v.name(), i.caps.level(v).name()));
    }
    let sha = match &i.head_sha {
        Some(h) if *h == i.installed_sha => format!("installed {} = head", i.installed_sha),
        Some(h) => format!("installed {} DIFFERS from head {h}", i.installed_sha),
        None => format!("installed {}, head unknown", i.installed_sha),
    };
    o.push_str(&format!("sha: {sha}\n"));
    // REL-4: the fleet runs a tagged release; `release.yml` sets ROLEKIT_RELEASE_TAG.
    match option_env!("ROLEKIT_RELEASE_TAG").filter(|t| !t.is_empty()) {
        Some(t) => o.push_str(&format!("release: tag {t}\n")),
        None => o.push_str("release: working tree (not a tagged release)\n"),
    }
    let live: std::collections::BTreeSet<&String> = i.live.iter().collect();
    let held: std::collections::BTreeSet<&String> =
        i.leases.iter().filter_map(|l| l.holder.as_ref()).collect();
    let no_session: Vec<&str> = i
        .leases
        .iter()
        .filter(|l| l.holder.as_ref().is_none_or(|h| !live.contains(h)))
        .map(|l| l.role_key.as_str())
        .collect();
    let no_lease = live.iter().filter(|s| !held.contains(**s)).count();
    o.push_str(&format!(
        "leases with no session: {}{}\n",
        no_session.len(),
        list(&no_session)
    ));
    o.push_str(&format!("sessions with no lease: {no_lease}\n"));
    let stray: usize = i.stray_ids.iter().map(|(_, n)| n).sum();
    let files: Vec<&str> = i
        .stray_ids
        .iter()
        .filter(|(_, n)| *n > 0)
        .map(|(f, _)| f.as_str())
        .collect();
    o.push_str(&format!(
        "literal session ids outside leases: {stray}{}\n",
        list(&files)
    ));
    match &i.desk.oldest_age_secs {
        Some(a) => o.push_str(&format!("desk: {} open, oldest {}\n", i.desk.open, age(*a))),
        None => o.push_str(&format!("desk: {} open\n", i.desk.open)),
    }
    if let Some(m) = i.store_mode {
        if m & 0o077 != 0 {
            o.push_str(&format!("RELEASE BLOCKER (DSK-32): the store file mode is {m:03o}; only the operator may read it (chmod 600)\n"));
        } else {
            o.push_str(&format!("store file mode: {m:03o}\n"));
        }
    }
    let weak: Vec<String> = VERBS
        .iter()
        .filter(|v| i.caps.level(**v) != Level::Enforced)
        .map(|v| format!("{} {}", v.name(), i.caps.level(*v).name()))
        .collect();
    if weak.is_empty() {
        o.push_str(&format!("{CLAIM}\n"));
    } else {
        o.push_str(&format!("{CLAIM} Not enforced: {}.\n", weak.join(", ")));
    }
    o
}

fn list(items: &[&str]) -> String {
    if items.is_empty() {
        String::new()
    } else {
        format!(" ({})", items.join(", "))
    }
}

pub fn render_status(c: &Counters, d: &DeskStat) -> String {
    let oldest = d.oldest_age_secs.map(age).unwrap_or_else(|| "-".into());
    format!(
        "desk: {} open, {} overdue, oldest {oldest}\nreached_owner_7d {}\nclosed_by_owner_7d {}\ndefects {}\nmisses {}\nhops_per_ask {:.1}\ntwo_way_reached_owner {}\n",
        d.open,
        d.overdue,
        c.reached_owner_7d,
        c.closed_by_owner_7d,
        c.defects,
        c.misses,
        c.hops_per_ask,
        c.two_way_reached_owner
    )
}

/// Scan the files of `home` (not the lease stores) and count literal session ids in each.
pub fn scan_stray_ids(home: &Path) -> Vec<(String, usize)> {
    let mut out = vec![];
    let Ok(rd) = std::fs::read_dir(home) else {
        return out;
    };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        if ID_HOMES.contains(&name.as_str()) || !e.path().is_file() {
            continue;
        }
        if let Ok(t) = std::fs::read_to_string(e.path()) {
            let n = count_ids(&t);
            if n > 0 {
                out.push((name, n));
            }
        }
    }
    out.sort();
    out
}

/// The input from a home: leases are the key store, live sessions come from the runner.
pub fn gather(home: &Path, caps: Capabilities, head: Option<String>) -> Res<Input> {
    use std::os::unix::fs::PermissionsExt;
    let st = crate::store::Store::shared(home)?.load()?;
    let runner = crate::runner::from_env(home)?;
    let live = runner.list(&[])?;
    let leases = st
        .entries
        .iter()
        .map(|(k, e)| LeaseRow {
            role_key: k.clone(),
            holder: Some(e.id.clone()),
        })
        .collect();
    let store_mode = std::fs::metadata(home.join("assignments.json"))
        .ok()
        .map(|m| m.permissions().mode() & 0o777);
    Ok(Input {
        caps,
        installed_sha: option_env!("ROLEKIT_GIT_SHA")
            .unwrap_or("unknown")
            .to_string(),
        head_sha: head,
        leases,
        live,
        desk: DeskStat::default(),
        stray_ids: scan_stray_ids(home),
        store_mode,
    })
}

/// `git rev-parse HEAD` of the repository in `ROLEKIT_REPO`, if that variable is set.
pub fn repo_head() -> Option<String> {
    let repo = std::env::var_os("ROLEKIT_REPO")?;
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["rev-parse", "HEAD"])
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Commands of this module. `None` means that `cmd` is not one of them.
pub fn dispatch(cmd: &str, rest: &[String], home: &Path) -> Option<Res<i32>> {
    match cmd {
        "doctor" if rest.is_empty() => Some(
            gather(
                home,
                crate::adapters::Adapter::capabilities(&crate::adapters::FakeAdapter::new()),
                repo_head(),
            )
            .map(|i| {
                print!("{}", render(&i));
                0
            }),
        ),
        "status" if rest.is_empty() => {
            println!(
                "{}",
                render_status(&Counters::default(), &DeskStat::default()).trim_end()
            );
            Some(Ok(0))
        }
        "doctor" | "status" => Some(fail(USAGE, format!("rolekit {cmd} takes no argument"))),
        "drill" => Some(drill(rest, home)),
        _ => None,
    }
}

fn drill(rest: &[String], home: &Path) -> Res<i32> {
    match rest {
        [name, flag, fx] if name == "adapter" && flag == "--fixture" && fx == "paseo" => {
            crate::adapters::paseo::drill::run(home)?;
            let i = gather(home, crate::adapters::paseo::capabilities(), repo_head())?;
            let text = render(&i);
            print!("{text}");
            let levels = crate::adapters::VERBS
                .iter()
                .all(|v| text.contains(&format!("  {:<8}{}", v.name(), i.caps.level(*v).name())));
            if contains_session_id(&text) || !levels {
                return fail(
                    ERR,
                    "drill adapter step 3: doctor printed a session id, or missed a level",
                );
            }
            println!("step 3: ok   doctor printed zero session ids and one level for each verb");
            Ok(0)
        }
        [name, flag, which] if name == "adapter" && flag == "--conformance" => {
            let cli_dir = home.join("conformance-cli");
            let cli;
            let fake = crate::adapters::FakeAdapter::new();
            let adapter: &dyn crate::adapters::Adapter = match which.as_str() {
                "fake" => &fake,
                "cli" => {
                    cli = crate::adapters::cli::CliAdapter::new(
                        &cli_dir,
                        vec!["sleep".into(), "30".into()],
                    )?;
                    &cli
                }
                other => return fail(USAGE, format!("no adapter {other:?}: fake or cli")),
            };
            match crate::adapters::conformance(adapter) {
                Ok(()) => {
                    println!("conformance: ok on {which} (six calls)");
                    Ok(0)
                }
                Err(e) => fail(ERR, format!("conformance on {which}: {e}")),
            }
        }
        _ => fail(
            USAGE,
            "usage: rolekit drill adapter --fixture paseo | --conformance fake|cli",
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapters::{cli, paseo};

    fn id(n: u64) -> String {
        crate::runner::fake_id(n)
    }

    fn input(caps: Capabilities) -> Input {
        Input {
            caps,
            installed_sha: "abc123".into(),
            head_sha: Some("abc123".into()),
            leases: vec![
                LeaseRow {
                    role_key: "pm+alpha".into(),
                    holder: Some(id(1)),
                },
                LeaseRow {
                    role_key: "pm+beta".into(),
                    holder: Some(id(2)),
                },
            ],
            live: vec![id(1), id(9)],
            desk: DeskStat {
                open: 3,
                oldest_age_secs: Some(7200),
                overdue: 1,
            },
            stray_ids: vec![],
            store_mode: Some(0o600),
        }
    }

    #[test]
    fn prints_one_level_for_each_verb_and_no_session_id() {
        let t = render(&input(paseo::capabilities()));
        for v in VERBS {
            assert!(t.contains(&format!("  {:<8}", v.name())), "{t}");
        }
        assert!(
            t.contains("spawn   detected") && t.contains("gate    open"),
            "{t}"
        );
        assert!(!contains_session_id(&t), "{t}");
        assert!(t.contains("leases with no session: 1 (pm+beta)"), "{t}");
        assert!(t.contains("sessions with no lease: 1"), "{t}");
        assert!(t.contains("desk: 3 open, oldest 2h"), "{t}");
        assert!(t.contains("sha: installed abc123 = head"), "{t}");
    }

    #[test]
    fn no_full_enforcement_claim() {
        for caps in [paseo::capabilities(), cli::capabilities()] {
            let t = render(&input(caps));
            let low = t.to_lowercase();
            assert!(t.contains(CLAIM), "{t}");
            assert!(
                !low.contains("fully enforced")
                    && !low.contains("all verbs enforced")
                    && !low.contains("fully protected"),
                "{t}"
            );
            assert!(t.contains("Not enforced:"), "{t}");
        }
        // Even an all-enforced adapter claims only what passes through rolekit.
        let t = render(&input(crate::adapters::Adapter::capabilities(
            &crate::adapters::FakeAdapter::new(),
        )));
        assert!(t.contains(CLAIM) && !t.contains("Not enforced"), "{t}");
        assert!(!t.to_lowercase().contains("fully"), "{t}");
    }

    #[test]
    fn a_differing_sha_is_named() {
        let mut i = input(paseo::capabilities());
        i.head_sha = Some("def456".into());
        assert!(render(&i).contains("DIFFERS from head def456"));
        i.head_sha = None;
        assert!(render(&i).contains("head unknown"));
    }

    #[test]
    fn store_file_mode() {
        let mut i = input(paseo::capabilities());
        i.store_mode = Some(0o644);
        let t = render(&i);
        assert!(
            t.contains("RELEASE BLOCKER (DSK-32)") && t.contains("644"),
            "{t}"
        );
        i.store_mode = Some(0o600);
        assert!(!render(&i).contains("RELEASE BLOCKER"));
    }

    #[test]
    fn stray_ids_are_counted_by_file_and_never_printed() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(
            d.path().join("assignments.json"),
            format!("{{\"id\":\"{}\"}}", id(1)),
        )
        .unwrap();
        std::fs::write(
            d.path().join("notes.txt"),
            format!("see {} and {}", id(1), id(1)),
        )
        .unwrap();
        let s = scan_stray_ids(d.path());
        assert_eq!(s, vec![("notes.txt".to_string(), 2)]);
        let mut i = input(paseo::capabilities());
        i.stray_ids = s;
        let t = render(&i);
        assert!(
            t.contains("literal session ids outside leases: 2 (notes.txt)"),
            "{t}"
        );
        assert!(!contains_session_id(&t));
    }

    #[test]
    fn status_prints_every_counter_of_the_field_names_table() {
        let t = render_status(&Counters::default(), &DeskStat::default());
        for n in [
            "reached_owner_7d",
            "closed_by_owner_7d",
            "defects",
            "misses",
            "hops_per_ask",
            "two_way_reached_owner",
        ] {
            assert!(t.contains(n), "{n} missing in {t}");
        }
    }

    #[test]
    fn session_id_detector_sees_a_bare_id_and_ignores_a_role_key() {
        assert!(contains_session_id(&format!("x {} y", id(1))));
        assert!(!contains_session_id("pm+alpha and worker+fix-race"));
    }
}
