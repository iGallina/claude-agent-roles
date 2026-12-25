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
            "#!/bin/sh\ncase \"$1\" in\n--version) echo 0.22.2;;\nls) cat '{d}/agents.json';;\n\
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

#[test]
fn a_child_that_waits_on_a_prompt_has_an_open_turn() {
    let w = world();
    w.status("idle", "idle");
    let text = std::fs::read_to_string(w.b.path().join("agents.json")).unwrap();
    std::fs::write(
        w.b.path().join("agents.json"),
        text.replace(r#""id":"a-child","#, r#""id":"a-child","waitingOn":1,"#),
    )
    .unwrap();
    w.run(&["tick"], None);
    assert_eq!(w.rows("kind = 'stopped-no-report'"), 0);
}
