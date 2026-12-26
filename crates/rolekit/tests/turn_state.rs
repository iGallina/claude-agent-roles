//! The `paseo` adapter feeds the turn state: the busy hold and W3 work without `rolekit state`.
mod common;
use common::{Box_, Run, T0};
use rolekit::runner::{Fake, Runner};
use std::os::unix::fs::PermissionsExt;

const CHILD: &str = "task-worker+t1";
const OWNER: &str = "owner-desk";

struct World {
    b: Box_,
    paseo: String,
    owner: String,
    child: String,
}

/// An owner and its child hold leases; a stand-in `paseo` lists both with the status a test sets.
fn world() -> World {
    let b = Box_::sandbox();
    let fake = Fake::persisted(b.path()).unwrap();
    let owner = fake.spawn(&[]).unwrap();
    let child = fake.spawn(&[]).unwrap();
    for (key, sid, parent) in [(OWNER, &owner, None), (CHILD, &child, Some(OWNER))] {
        let mut args = vec!["set", key, sid, "--name", "n", "--desc", "d"];
        if let Some(p) = parent {
            args.extend(["--parent", p]);
        }
        let r = b.run(&args);
        assert_eq!(r.code, 0, "{}", r.err);
    }
    let bin = b.path().join("paseo-stand-in");
    std::fs::write(
        &bin,
        format!(
            "#!/bin/sh\ncase \"$1\" in\n--version) echo 0.22.2;;\nls) case \"$*\" in *' -a '*) cat '{d}/all.json' 2>/dev/null || cat '{d}/agents.json';;\n\
             *) cat '{d}/agents.json';; esac;;\n\
             permit) cat '{d}/permits.json' 2>/dev/null || echo '[]';;\n\
             inspect) echo '{{\"Status\":\"idle\"}}';;\n*) echo '{{}}';;\nesac\n",
            d = b.path().display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    let paseo = bin.to_str().unwrap().to_string();
    World {
        b,
        paseo,
        owner,
        child,
    }
}

impl World {
    fn status(&self, owner: &str, child: &str) {
        let row = |id: &str, sid: &str, status: &str| {
            format!(r#"{{"id":"{id}","status":"{status}","labels":["rolekit_session={sid}"]}}"#)
        };
        std::fs::write(
            self.b.path().join("agents.json"),
            format!(
                "[{},{}]",
                row("a-owner", &self.owner, owner),
                row("a-child", &self.child, child)
            ),
        )
        .unwrap();
    }

    fn run(&self, args: &[&str], session: Option<&str>) -> Run {
        let mut env = vec![
            ("ROLEKIT_RUNNER", "paseo"),
            ("ROLEKIT_PASEO_BIN", self.paseo.as_str()),
        ];
        if let Some(s) = session {
            env.push(("ROLEKIT_SESSION", s));
        }
        let r = self.b.run_at(T0, args, &env);
        assert_eq!(r.code, 0, "{args:?}: {}{}", r.out, r.err);
        r
    }

    fn tick_at(&self, secs: i64) {
        let env = [
            ("ROLEKIT_RUNNER", "paseo"),
            ("ROLEKIT_PASEO_BIN", self.paseo.as_str()),
        ];
        let r = self.b.run_at(&common::at(secs), &["tick"], &env);
        assert_eq!(r.code, 0, "{}{}", r.out, r.err);
    }

    fn rows(&self, filter: &str) -> i64 {
        self.b
            .db()
            .query_row(
                &format!("SELECT COUNT(*) FROM messages WHERE {filter}"),
                [],
                |r| r.get(0),
            )
            .unwrap()
    }
}

#[test]
fn a_row_waits_while_the_holder_runs_and_goes_when_it_is_idle() {
    let w = world();
    let payload = w.b.path().join("report.md");
    std::fs::write(&payload, "done").unwrap();
    w.status("running", "running");
    w.run(
        &[
            "report",
            "--status",
            "DONE",
            "--payload",
            payload.to_str().unwrap(),
        ],
        Some(&w.child),
    );
    let r = w.run(&["deliver"], None);
    assert!(r.out.contains("delivered 0"), "{}{}", r.out, r.err);
    w.status("idle", "running");
    let r = w.run(&["deliver"], None);
    assert!(r.out.contains("delivered 1"), "{}{}", r.out, r.err);
}

#[test]
fn a_live_idle_child_with_no_report_wakes_its_owner() {
    let w = world();
    let stopped = "kind = 'stopped-no-report' AND to_role = 'owner-desk'";
    w.status("idle", "running");
    w.run(&["tick"], None);
    assert_eq!(w.rows(stopped), 0);
    w.status("idle", "idle");
    w.run(&["tick"], None);
    assert_eq!(w.rows(stopped), 1);
}

impl World {
    /// Adds `waitingOn: 1` to one `ls` row: background work or an awaited finish notice.
    fn waits(&self, id: &str) {
        let path = self.b.path().join("agents.json");
        let text = std::fs::read_to_string(&path).unwrap();
        let from = format!(r#""id":"{id}","#);
        let to = format!(r#""id":"{id}","waitingOn":1,"#);
        std::fs::write(path, text.replace(&from, &to)).unwrap();
    }

    fn prompt_open(&self, id: &str) {
        std::fs::write(
            self.b.path().join("permits.json"),
            format!(r#"[{{"id":"p1","agentId":"{id}","name":"plan"}}]"#),
        )
        .unwrap();
    }
}

#[test]
fn an_idle_holder_that_awaits_a_finish_notice_gets_its_row_at_once() {
    let w = world();
    let payload = w.b.path().join("report.md");
    std::fs::write(&payload, "done").unwrap();
    w.status("idle", "idle");
    w.waits("a-owner");
    w.run(
        &[
            "report",
            "--status",
            "DONE",
            "--payload",
            payload.to_str().unwrap(),
        ],
        Some(&w.child),
    );
    let r = w.run(&["deliver"], None);
    assert!(r.out.contains("delivered 1"), "{}{}", r.out, r.err);
}

#[test]
fn an_idle_child_with_an_open_permission_prompt_has_an_open_turn() {
    let w = world();
    w.status("idle", "idle");
    w.prompt_open("a-child");
    w.run(&["tick"], None);
    assert_eq!(w.rows("kind = 'stopped-no-report'"), 0);
}

#[test]
fn a_failed_permit_list_leaves_the_status_word() {
    let w = world();
    w.status("idle", "idle");
    std::fs::write(w.b.path().join("permits.json"), "{}").unwrap();
    w.run(&["tick"], None);
    assert_eq!(w.rows("kind = 'stopped-no-report'"), 1);
}

#[test]
fn a_permission_prompt_row_comes_from_the_permit_list_not_from_waiting_on() {
    use rolekit::adapters::paseo::ShellDaemon;
    use rolekit::runner::Obs;
    let w = world();
    let d = ShellDaemon::with_state(&w.paseo, &w.b.path().join("events"));
    let prompted = |d: &ShellDaemon| {
        d.read_events(0)
            .unwrap()
            .0
            .into_iter()
            .filter(|o| matches!(o, Obs::PermissionPrompt { .. }))
            .count()
    };
    w.status("running", "running");
    w.waits("a-owner");
    d.poll(0).unwrap();
    d.poll(700).unwrap();
    assert_eq!(prompted(&d), 0);
    w.prompt_open("a-child");
    d.poll(800).unwrap();
    std::fs::write(w.b.path().join("permits.json"), "{}").unwrap();
    d.poll(1300).unwrap();
    w.prompt_open("a-child");
    d.poll(1500).unwrap();
    assert_eq!(prompted(&d), 1);
}

/// The feed lists background agents too (`-a`), and reads nothing from an archived row.
#[test]
fn an_archived_row_says_nothing_about_the_turn() {
    let w = world();
    w.status("idle", "idle");
    let path = w.b.path().join("agents.json");
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(
        path,
        text.replace(
            r#""id":"a-child","#,
            r#""id":"a-child","archivedAt":"2026-01-01T00:00:00Z","#,
        ),
    )
    .unwrap();
    w.run(&["tick"], None);
    assert_eq!(w.rows("kind = 'stopped-no-report'"), 0);
}

/// A holder in a background workspace is listed with `-a` only.
#[test]
fn a_background_holder_feeds_the_turn_state() {
    let w = world();
    w.status("idle", "idle");
    let dir = w.b.path();
    std::fs::rename(dir.join("agents.json"), dir.join("all.json")).unwrap();
    std::fs::write(dir.join("agents.json"), "[]").unwrap();
    w.run(&["tick"], None);
    assert_eq!(w.rows("kind = 'stopped-no-report'"), 1);
}

/// W3: an idle child that waits on something it started is often woken by it. It is excused for
/// `wait_excuse` (30 minutes), then it is stalled.
#[test]
fn an_idle_child_that_waits_on_its_own_work_is_excused_for_a_limited_time() {
    let w = world();
    let stopped = "kind = 'stopped-no-report'";
    w.status("idle", "idle");
    w.waits("a-child");
    for secs in [0, 29 * 60] {
        w.tick_at(secs);
        assert_eq!(w.rows(stopped), 0, "at {secs} s");
    }
    w.tick_at(31 * 60);
    assert_eq!(w.rows(stopped), 1);
}

#[test]
fn a_home_table_sets_the_time_of_the_excuse() {
    let w = world();
    std::fs::write(
        w.b.path().join("wake-table.json"),
        r#"{"wait_excuse":"5m"}"#,
    )
    .unwrap();
    w.status("idle", "idle");
    w.waits("a-child");
    w.tick_at(0);
    assert_eq!(w.rows("kind = 'stopped-no-report'"), 0);
    w.tick_at(6 * 60);
    assert_eq!(w.rows("kind = 'stopped-no-report'"), 1);
}
