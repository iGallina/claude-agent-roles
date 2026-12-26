//! The job reads its feeds: who coordinates, who is above them, what each session waits on and what
//! became of the pull requests of the open items.
mod common;
use common::{Box_, T0};
use rolekit::digest::watch::{Permission, Record, SessionView};
use rolekit::leases;
use rolekit::runner::{Fake, Runner};
use std::os::unix::fs::PermissionsExt;

const DESK: &str = "owner-desk";
const WORKER: &str = "task-worker+alpha";

fn secs(min: i64) -> i64 {
    rolekit::clock::parse_rfc3339(T0).unwrap() + min * 60
}

struct W {
    b: Box_,
}

impl W {
    fn new() -> W {
        let w = W { b: Box_::sandbox() };
        std::fs::write(
            w.b.path().join("digest.json"),
            format!(r#"{{"role":"{DESK}","repos":{{"widgets":"example-org/widgets"}}}}"#),
        )
        .unwrap();
        w
    }
    fn fake(&self) -> Fake {
        Fake::persisted(self.b.path()).unwrap()
    }
    fn hold(&self, role: &str, above: Option<&str>) -> String {
        let sid = self.fake().spawn(&[format!("role={role}")]).unwrap();
        leases::bind(
            &self.b.db(),
            &leases::Bind {
                role_key: role,
                session_id: &sid,
                spawned_by_role: None,
                reply_to_role: above,
                scope: "alpha",
            },
            T0,
        )
        .unwrap();
        sid
    }
    fn job(&self, min: i64, env: &[(&str, &str)]) -> String {
        let at = rolekit::clock::rfc3339(secs(min));
        let r = self.b.run_at(&at, &["digest", "tick"], env);
        assert_eq!(r.code, 0, "{} {}", r.out, r.err);
        r.out
    }
    fn inbox(&self, sid: &str) -> Vec<String> {
        self.fake().inbox(sid)
    }
}

fn asking(since_min: i64) -> SessionView {
    SessionView {
        running: true,
        permissions: Some(vec![Permission {
            id: "p1".into(),
            tool: "Bash".into(),
            since: Some(secs(since_min) as f64),
        }]),
        open_calls: Some(Vec::new()),
        records: Some(Vec::new()),
        ..SessionView::default()
    }
}

fn waiting(text: &str) -> SessionView {
    SessionView {
        idle_since: Some(secs(0) as f64),
        last_activity: Some(secs(0) as f64),
        permissions: Some(Vec::new()),
        records: Some(vec![Record::prompt("u1", secs(0) as f64, text)]),
        ..SessionView::default()
    }
}

#[test]
fn a_stuck_coordinator_goes_to_the_holder_above_or_to_the_owner() {
    let w = W::new();
    let worker = w.hold(WORKER, None);
    let desk = w.hold(DESK, Some(WORKER));
    w.fake().set_view(&desk, asking(-10)).unwrap();
    w.job(0, &[]);
    w.job(2, &[]);
    w.job(4, &[]);
    let above = w.inbox(&worker);
    assert_eq!(above.len(), 1, "{above:?}");
    assert!(above[0].contains("permission prompt"), "{above:?}");

    let w = W::new();
    let desk = w.hold(DESK, None);
    w.fake().set_view(&desk, asking(-10)).unwrap();
    w.job(0, &[]);
    let out = w.job(2, &[]);
    assert!(out.contains("ALARM watch: [blocked] owner-desk"), "{out}");
}

#[test]
fn a_role_that_spawns_nobody_is_no_coordinator() {
    let w = W::new();
    let worker = w.hold(WORKER, None);
    w.fake().set_view(&worker, asking(-10)).unwrap();
    w.job(0, &[]);
    assert!(!w.job(2, &[]).contains("ALARM"));
}

#[test]
fn a_prompt_with_no_answer_reaches_the_digest_holder_once() {
    let w = W::new();
    let desk = w.hold(DESK, None);
    let worker = w.hold(WORKER, None);
    w.fake()
        .set_view(&worker, waiting("ship the widget"))
        .unwrap();
    w.job(1, &[]);
    assert!(w.inbox(&desk).is_empty(), "not idle for 3 minutes yet");
    w.job(4, &[]);
    w.job(6, &[]);
    let inbox = w.inbox(&desk);
    assert_eq!(inbox.len(), 1, "{inbox:?}");
    assert!(inbox[0].contains("[urgent] task-worker+alpha"), "{inbox:?}");
    assert!(inbox[0].contains("ship the widget"), "{inbox:?}");
}

#[test]
fn the_digest_holders_own_prompt_goes_to_the_owner() {
    let w = W::new();
    let desk = w.hold(DESK, None);
    w.fake().set_view(&desk, waiting("are you there")).unwrap();
    let out = w.job(4, &[]);
    assert!(out.contains("ALARM watch: [urgent]"), "{out}");
    assert!(w.inbox(&desk).is_empty());
}

#[test]
fn a_merge_seen_after_an_open_sighting_closes_the_row() {
    let w = W::new();
    let desk = w.hold(DESK, None);
    let dir = tempfile::tempdir().unwrap();
    let gh = dir.path().join("gh");
    let state = dir.path().join("state");
    let script = format!(
        "#!/bin/sh\n[ \"$3\" = https://github.com/example-org/widgets/pull/7 ] || exit 1\nprintf '{{\"state\":\"%s\"}}' \"$(cat {})\"\n",
        state.display()
    );
    std::fs::write(&gh, script).unwrap();
    std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(&state, "OPEN").unwrap();
    let env = [("ROLEKIT_GH_BIN", gh.to_str().unwrap())];
    let payload = w.b.path().join("p.md");
    std::fs::write(
        &payload,
        "widgets#7 is ready: https://github.com/example-org/widgets/pull/7",
    )
    .unwrap();
    w.b.db()
        .execute(
            "INSERT INTO messages (kind, from_role, to_role, scope, generation, status, payload_path, created_at)
             VALUES ('report', ?1, ?2, 'alpha', 1, 'queued', ?3, ?4)",
            rusqlite::params![WORKER, DESK, payload.display().to_string(), T0],
        )
        .unwrap();
    w.job(0, &env);
    w.job(6, &env);
    std::fs::write(&state, "MERGED").unwrap();
    w.job(12, &env);
    w.job(40, &env);
    let status: String =
        w.b.db()
            .query_row("SELECT status FROM messages", [], |r| r.get(0))
            .unwrap();
    assert_eq!(status, "closed");
    assert!(w.inbox(&desk).is_empty());
}

#[test]
fn a_pull_request_that_cannot_be_read_does_not_starve_the_others() {
    let w = W::new();
    w.hold(DESK, None);
    let dir = tempfile::tempdir().unwrap();
    let gh = dir.path().join("gh");
    let log = dir.path().join("log");
    let script = format!("#!/bin/sh\necho \"$3\" >> {}\nexit 1\n", log.display());
    std::fs::write(&gh, script).unwrap();
    std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
    let env = [("ROLEKIT_GH_BIN", gh.to_str().unwrap())];
    for n in 1..=11 {
        let payload = w.b.path().join(format!("p{n}.md"));
        std::fs::write(
            &payload,
            format!("https://github.com/example-org/widgets/pull/{n}"),
        )
        .unwrap();
        w.b.db()
            .execute(
                "INSERT INTO messages (kind, from_role, to_role, scope, generation, status, payload_path, created_at)
                 VALUES ('report', ?1, ?2, 'alpha', 1, 'queued', ?3, ?4)",
                rusqlite::params![WORKER, DESK, payload.display().to_string(), T0],
            )
            .unwrap();
    }
    w.job(0, &env);
    w.job(1, &env);
    w.job(2, &env);
    let seen = std::fs::read_to_string(&log).unwrap();
    let distinct: std::collections::BTreeSet<&str> = seen.lines().collect();
    assert_eq!(distinct.len(), 11, "{seen}");
}
