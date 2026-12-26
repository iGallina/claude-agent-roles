//! Council fix lane 3 (lifecycle): one red test for each finding F-54 to F-60, F-04 b and F-09.
//! Black box: the `rolekit` binary on a sandbox home with the fake adapter.
use rolekit::runner::{Fake, Runner};
use std::path::PathBuf;
use std::process::{Command, Output};

const NOW: &str = "2026-01-31T12:00:00Z";

struct Sb(tempfile::TempDir);

impl Sb {
    fn new() -> Sb {
        let s = Sb(tempfile::tempdir().unwrap());
        s.ok(&["init", "--sandbox"]);
        s
    }
    fn home(&self) -> PathBuf {
        self.0.path().join("kit")
    }
    fn cmd(&self, args: &[&str]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_rolekit"));
        c.args(args)
            .current_dir(self.0.path())
            .env_clear()
            .env("HOME", self.0.path())
            .env("ROLEKIT_HOME", self.home())
            .env("ROLEKIT_RUNNER", "fake")
            .env("ROLEKIT_NOW", NOW)
            .env("PATH", std::env::var_os("PATH").unwrap_or_default());
        c
    }
    fn run(&self, args: &[&str]) -> Output {
        self.cmd(args).output().unwrap()
    }
    fn ok(&self, args: &[&str]) -> String {
        let o = self.run(args);
        assert!(o.status.success(), "{args:?}: {o:?}");
        String::from_utf8(o.stdout).unwrap()
    }
    fn db(&self) -> rusqlite::Connection {
        rusqlite::Connection::open(self.home().join("rolekit.db")).unwrap()
    }
    fn sql(&self, q: &str) -> String {
        let db = self.db();
        let mut st = db.prepare(q).unwrap();
        let n = st.column_count();
        let rows: Vec<String> = st
            .query_map([], |r| {
                Ok((0..n)
                    .map(|i| {
                        r.get::<_, rusqlite::types::Value>(i)
                            .map(|v| match v {
                                rusqlite::types::Value::Null => "NULL".into(),
                                rusqlite::types::Value::Integer(i) => i.to_string(),
                                rusqlite::types::Value::Text(t) => t,
                                other => format!("{other:?}"),
                            })
                            .unwrap()
                    })
                    .collect::<Vec<_>>()
                    .join("|"))
            })
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        rows.join("\n")
    }
    fn exec(&self, q: &str) {
        self.db().execute_batch(q).unwrap();
    }
    fn fake(&self) -> Fake {
        Fake::persisted(&self.home()).unwrap()
    }
    /// A live session and an `active` lease at generation 1, scope `sandbox`.
    fn bind(&self, role: &str, parent: Option<&str>) -> String {
        self.bind_gen(role, parent, 1)
    }
    fn bind_gen(&self, role: &str, parent: Option<&str>, generation: u32) -> String {
        let id = self.fake().spawn(&[format!("role={role}")]).unwrap();
        let p = parent.map_or("NULL".to_string(), |p| format!("'{p}'"));
        self.exec(&format!("INSERT INTO leases(role_key,generation,state,holder_session_id,spawned_by_role,reply_to_role,scope,updated_at)
            VALUES('{role}',{generation},'active','{id}',{p},{p},'sandbox','{NOW}')"));
        id
    }
    fn roster(&self, json: &str) {
        std::fs::write(self.home().join("roster.json"), json).unwrap();
    }
    fn report(&self, from: &str, to: &str, generation: u32, state: &str) {
        self.exec(&format!("INSERT INTO messages(kind,from_role,to_role,scope,generation,status,payload_path,report_state,created_at)
            VALUES('report','{from}','{to}','sandbox',{generation},'queued','r.md','{state}','{NOW}')"));
    }
    fn lease_state(&self, role: &str, generation: u32) -> String {
        self.sql(&format!(
            "SELECT state FROM leases WHERE role_key='{role}' AND generation={generation}"
        ))
    }
    fn events(&self, kind: &str) -> usize {
        self.sql(&format!("SELECT count(*) FROM events WHERE kind='{kind}'"))
            .parse()
            .unwrap()
    }
}

fn holder(s: &Sb, role: &str) -> String {
    s.sql(&format!(
        "SELECT holder_session_id FROM leases WHERE role_key='{role}' AND state='active'"
    ))
}

// F-54: a live holder whose last turn failed is rotated (LIF-8).
#[test]
fn f54_live_holder_with_a_failed_turn_is_rotated() {
    let s = Sb::new();
    let a = s.bind("pm+x", None);
    s.fake().push_event("turn_failure", &a).unwrap();
    let out = s.ok(&["tick"]);
    assert!(
        out.lines()
            .any(|l| l == "ROTATED pm+x generation 2 (cannot-take-turn)"),
        "{out}"
    );
    assert_eq!(s.lease_state("pm+x", 2), "active");
}

// F-55: the cold start carries the role state file and a bounded note (LIF-2, LIF-3).
#[test]
fn f55_cold_start_has_the_state_file_and_the_note() {
    let s = Sb::new();
    s.bind("pm+x", None);
    std::fs::create_dir_all(s.home().join("state")).unwrap();
    std::fs::write(s.home().join("state/pm+x.md"), "NEXT: finish the review").unwrap();
    std::fs::create_dir_all(s.home().join("notes/pm+x")).unwrap();
    std::fs::write(
        s.home().join("notes/pm+x/1.md"),
        format!("careful: {}", "n".repeat(5000)),
    )
    .unwrap();
    s.ok(&["rotate", "--role", "pm+x"]);
    let inbox = s.fake().inbox(&holder(&s, "pm+x")).join("\n");
    assert!(
        inbox.contains("STATE FILE\nNEXT: finish the review"),
        "{inbox}"
    );
    assert!(inbox.contains("NOTE\ncareful:"), "{inbox}");
    assert!(!inbox.contains(&"n".repeat(2100)), "the note is bounded");
}

// F-56: a row of another scope stays queued; each delivered row has a delivery record; no empty label.
#[test]
fn f56_rotation_checks_scope_records_delivery_and_sets_no_empty_label() {
    let s = Sb::new();
    s.bind("pm+x", None);
    s.exec(&format!("INSERT INTO messages(kind,from_role,to_role,scope,generation,status,payload_path,created_at)
        VALUES('report','worker+a','pm+x','client-b',1,'queued','a.md','{NOW}'),
              ('report','worker+b','pm+x','sandbox',1,'queued','b.md','{NOW}')"));
    s.ok(&["rotate", "--role", "pm+x"]);
    assert_eq!(
        s.sql("SELECT status FROM messages WHERE scope='client-b'"),
        "queued"
    );
    assert_eq!(
        s.sql("SELECT status FROM messages WHERE scope='sandbox'"),
        "delivered"
    );
    assert_eq!(
        s.sql("SELECT record||'|'||generation||'|'||scope FROM message_records WHERE record='delivery'"),
        "delivery|2|sandbox"
    );
    let world = std::fs::read_to_string(s.home().join("fake-runner.json")).unwrap();
    assert!(!world.contains("spawned_by_role=\""), "{world}");
    assert!(!world.contains("\"spawned_by_role=\""), "{world}");
}

// F-57: a crash after `runner.spawn` leaves a rotating lease; the next tick recovers it.
#[test]
fn f57_tick_recovers_a_rotation_that_a_crash_left_half_done() {
    let s = Sb::new();
    let a = s.bind("pm+x", None);
    s.exec("UPDATE leases SET state='rotating', updated_at='2026-01-31T11:00:00Z' WHERE role_key='pm+x'");
    let b = s
        .fake()
        .spawn(&["role=pm+x".into(), "scope=sandbox".into()])
        .unwrap();
    s.ok(&["tick"]);
    s.ok(&["tick"]);
    assert_eq!(
        s.sql("SELECT count(*) FROM leases WHERE role_key='pm+x' AND state='active'"),
        "1"
    );
    assert_eq!(
        s.sql("SELECT count(*) FROM leases WHERE role_key='pm+x' AND state='rotating'"),
        "0"
    );
    let live = s.fake().list(&["role=pm+x".to_string()]).unwrap();
    assert_eq!(live.len(), 1, "{live:?}");
    assert!(live[0] == b || live[0] == a, "{live:?}");
    assert_eq!(holder(&s, "pm+x"), live[0]);
}

// F-57 b: a crash before `runner.spawn` (nothing new exists) puts the old holder back to active.
#[test]
fn f57_a_rotation_with_no_new_session_goes_back_to_active() {
    let s = Sb::new();
    let a = s.bind("pm+x", None);
    s.exec("UPDATE leases SET state='rotating', updated_at='2026-01-31T11:00:00Z' WHERE role_key='pm+x'");
    s.ok(&["tick"]);
    assert_eq!(s.lease_state("pm+x", 1), "active");
    assert_eq!(holder(&s, "pm+x"), a);
}

fn done_when_roster(s: &Sb, cmd: &str) {
    s.roster(&format!(
        r#"{{"roles":{{"pm":{{"kind":"perennial"}},"worker":{{"kind":"ephemeral","done_when":"{cmd}"}}}}}}"#
    ));
}

// F-58 a: a BLOCKED report does not archive the worker.
#[test]
fn f58_a_blocked_report_is_not_accepted() {
    let s = Sb::new();
    done_when_roster(&s, "true");
    s.bind("pm+x", None);
    s.bind("worker+w", Some("pm+x"));
    s.report("worker+w", "pm+x", 1, "BLOCKED");
    s.ok(&["tick"]);
    assert_eq!(s.lease_state("worker+w", 1), "active");
    s.report("worker+w", "pm+x", 1, "DONE");
    s.ok(&["tick"]);
    assert_eq!(s.lease_state("worker+w", 1), "retired");
}

// F-58 b: the report of generation 1 does not accept generation 2.
#[test]
fn f58_a_report_of_an_older_generation_is_not_accepted() {
    let s = Sb::new();
    done_when_roster(&s, "true");
    s.bind("pm+x", None);
    s.exec(&format!(
        "INSERT INTO leases(role_key,generation,state,holder_session_id,scope,updated_at)
        VALUES('worker+w',1,'retired','gone','sandbox','{NOW}')"
    ));
    s.bind_gen("worker+w", Some("pm+x"), 2);
    s.report("worker+w", "pm+x", 1, "DONE");
    s.ok(&["tick"]);
    assert_eq!(s.lease_state("worker+w", 2), "active");
}

// F-58 c: `done_when` runs in the home, with a time limit.
#[test]
fn f58_done_when_has_a_time_limit() {
    let s = Sb::new();
    done_when_roster(&s, "sleep 600");
    s.bind("pm+x", None);
    s.bind("worker+w", Some("pm+x"));
    s.report("worker+w", "pm+x", 1, "DONE");
    let t = std::time::Instant::now();
    let o = s
        .cmd(&["tick"])
        .env("ROLEKIT_DONE_WHEN_TIMEOUT_SECS", "1")
        .output()
        .unwrap();
    assert!(
        t.elapsed() < std::time::Duration::from_secs(30),
        "tick took {:?}",
        t.elapsed()
    );
    assert!(o.status.success() || o.status.code() == Some(2), "{o:?}");
    assert_eq!(s.lease_state("worker+w", 1), "active");
}

// F-59 a: `tick` closes a live session that no lease holds any more.
#[test]
fn f59_tick_reaches_the_closer() {
    let s = Sb::new();
    let a = s.bind("pm+x", None);
    s.exec("UPDATE leases SET state='retired' WHERE role_key='pm+x'");
    let out = s.ok(&["tick"]);
    assert_eq!(
        s.fake().inspect(&a).unwrap(),
        rolekit::runner::Agent::Archived,
        "{out}"
    );
}

// F-59 b: a store error is an error, not an empty list; nothing is archived.
#[test]
fn f59_a_store_error_archives_nothing() {
    let s = Sb::new();
    let a = s.bind("pm+x", None);
    s.exec("ALTER TABLE leases RENAME COLUMN holder_session_id TO holder_x");
    let o = s.run(&["tick"]);
    assert_eq!(
        s.fake().inspect(&a).unwrap(),
        rolekit::runner::Agent::Live,
        "{o:?}"
    );
    assert!(
        !o.status.success() || String::from_utf8_lossy(&o.stderr).contains("tick"),
        "a silent success: {o:?}"
    );
}

// F-60: no person name in the lifecycle test fixtures.
#[test]
fn f60_lifecycle_fixtures_carry_no_person_name() {
    let name = ["I", "an"].concat();
    let text = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/src/lifecycle/tests.rs"
    ))
    .unwrap();
    let hits: Vec<&str> = text
        .lines()
        .filter(|l| l.contains(&format!("{name}:")))
        .collect();
    assert!(hits.is_empty(), "{hits:?}");
}

// F-04 b: rotate, archive and a vacant lease each write one `events` row (STO-3).
#[test]
fn f04_lifecycle_transitions_write_events() {
    let s = Sb::new();
    s.bind("pm+x", None);
    s.bind("pm+y", None);
    let z = s.bind("pm+z", None);
    s.ok(&["rotate", "--role", "pm+x"]);
    assert_eq!(s.events("lease_rotated"), 1);
    s.ok(&["archive", "--role", "pm+y"]);
    assert_eq!(s.events("lease_archived"), 1);
    s.fake().archive(&z).unwrap();
    s.ok(&["tick"]);
    assert_eq!(s.events("lease_vacant"), 1);
}

// F-09: the drill runs through the SQL stores of a sandbox home.
#[test]
fn f09_replace_holder_drill_uses_the_sql_stores() {
    let s = Sb::new();
    let out = s.ok(&["drill", "replace-holder"]);
    assert!(
        out.trim_end().ends_with("drill replace-holder: ok"),
        "{out}"
    );
    assert!(
        s.sql("SELECT count(*) FROM leases WHERE role_key='pm+x' AND generation>=2")
            .parse::<u32>()
            .unwrap()
            >= 1
    );
    assert!(s.events("lease_rotated") >= 1);
}

#[test]
fn f09_replace_holder_drill_refuses_a_home_with_no_sandbox_mark() {
    let home = tempfile::tempdir().unwrap();
    let o = Command::new(env!("CARGO_BIN_EXE_rolekit"))
        .args(["drill", "replace-holder"])
        .env_clear()
        .env("HOME", home.path())
        .env("ROLEKIT_HOME", home.path().join("kit"))
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(2), "{o:?}");
}

// F-57 c: a rotation that is still in flight (inside the grace time) is left alone.
#[test]
fn f57_a_fresh_rotating_lease_is_not_touched() {
    let s = Sb::new();
    s.bind("pm+x", None);
    s.exec("UPDATE leases SET state='rotating' WHERE role_key='pm+x'");
    s.ok(&["tick"]);
    assert_eq!(s.lease_state("pm+x", 1), "rotating");
}

// A rotation gives the wrapper the pool and the account of the slot that the role holds.
#[test]
fn a_rotation_carries_the_pool_and_account_labels() {
    let s = Sb::new();
    s.bind("pm+x", None);
    s.ok(&[
        "pool",
        "upsert",
        "pool-b",
        "--provider",
        "provider-b",
        "--account",
        "acct-2",
        "--scope",
        "sandbox",
        "--allowed-scopes",
        "sandbox",
        "--wip-limit",
        "2",
    ]);
    s.exec("INSERT INTO pool_leases(role_key,pool,scope) VALUES('pm+x','pool-b','sandbox')");
    s.ok(&["rotate", "--role", "pm+x"]);
    let labelled = s
        .fake()
        .list(&["pool=pool-b".into(), "account=acct-2".into()])
        .unwrap();
    assert_eq!(labelled, [holder(&s, "pm+x")]);
}
