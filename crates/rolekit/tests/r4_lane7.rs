//! Round-4 fix lane 7: triage group key scope (F-109), outward refusal format (F-03),
//! outward model revision reset (B-25b). Each CLI test drives the `rolekit` binary on a LIVE home.

use rusqlite::{Connection, params};
use std::path::PathBuf;
use std::process::Command;

const T0: &str = "2026-01-31T12:00:00Z";

struct Out {
    code: i32,
    out: String,
    err: String,
}

struct LiveHome {
    home: tempfile::TempDir,
    user: tempfile::TempDir,
}

impl LiveHome {
    fn new() -> Self {
        let h = Self {
            home: tempfile::tempdir().unwrap(),
            user: tempfile::tempdir().unwrap(),
        };
        let init = h.run(&["init"]);
        assert_eq!(init.code, 0, "init failed:\n{}{}", init.out, init.err);
        let tok = h.run(&["operator", "init"]);
        assert_eq!(tok.code, 0, "operator init failed:\n{}{}", tok.out, tok.err);
        h
    }

    fn run_env(&self, args: &[&str], env: &[(&str, &str)]) -> Out {
        let mut c = Command::new(env!("CARGO_BIN_EXE_rolekit"));
        c.args(args)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", self.user.path())
            .env("ROLEKIT_HOME", self.home.path())
            .env("ROLEKIT_RUNNER", "fake");
        for (k, v) in env {
            c.env(k, v);
        }
        let o = c.output().unwrap();
        Out {
            code: o.status.code().unwrap_or(-1),
            out: String::from_utf8_lossy(&o.stdout).into_owned(),
            err: String::from_utf8_lossy(&o.stderr).into_owned(),
        }
    }

    fn run(&self, args: &[&str]) -> Out {
        self.run_env(args, &[])
    }

    fn as_session(&self, sid: &str, args: &[&str]) -> Out {
        self.run_env(args, &[("ROLEKIT_SESSION", sid)])
    }

    fn db(&self) -> Connection {
        Connection::open(self.home.path().join("rolekit.db")).unwrap()
    }

    fn file(&self, name: &str, text: &str) -> PathBuf {
        let p = self.home.path().join(name);
        std::fs::write(&p, text).unwrap();
        p
    }

    fn lease(&self, role: &str, session: &str, scope: &str) {
        self.db()
            .execute(
                "INSERT INTO leases (role_key, generation, state, holder_session_id, scope) VALUES (?1,1,'active',?2,?3)",
                params![role, session, scope],
            )
            .unwrap();
    }

    fn report(&self, scope: &str, role: &str) {
        self.db()
            .execute(
                "INSERT INTO messages (kind, from_role, scope, generation, status, created_at) VALUES ('report',?1,?2,1,'queued',?3)",
                params![role, scope, T0],
            )
            .unwrap();
    }

    fn enqueue(&self, scope: &str) -> String {
        let p = self.file("draft.txt", "status update\n");
        let r = self.run(&[
            "outward",
            "enqueue",
            "--scope",
            scope,
            "--channel",
            "fake-mail",
            "--source-rev",
            "rev-1",
            "--payload",
            p.to_str().unwrap(),
        ]);
        assert_eq!(r.code, 0, "enqueue failed:\n{}{}", r.out, r.err);
        r.out.trim().to_string()
    }
}

#[test]
fn f109_summary_keyed_for_client_a_does_not_apply_to_client_b() {
    let h = LiveHome::new();
    h.report("client-a", "worker+x");
    h.report("client-b", "worker+x");

    let scoped = h.file(
        "scoped.json",
        r#"{"client-a/top-level/worker+x/report":"alpha summary only"}"#,
    );
    let r = h.run(&[
        "triage",
        "--json",
        "--summary-file",
        scoped.to_str().unwrap(),
    ]);
    assert_eq!(r.code, 0, "{}{}", r.out, r.err);
    let v: serde_json::Value = serde_json::from_str(&r.out).unwrap();
    let groups = v["groups"].as_array().unwrap();
    assert_eq!(groups.len(), 2, "{v}");
    let summary_for = |scope: &str| {
        groups.iter().find(|g| g["key"]["scope"] == scope).unwrap()["summary"].clone()
    };
    assert_eq!(
        summary_for("client-a"),
        "alpha summary only",
        "client-a group must receive its scoped summary:\n{v}"
    );
    assert!(
        summary_for("client-b").is_null(),
        "client-b group must NOT receive client-a's summary:\n{v}"
    );

    // An unscoped entry must not land on two clients either.
    let unscoped = h.file(
        "unscoped.json",
        r#"{"top-level/worker+x/report":"ambiguous summary"}"#,
    );
    let r2 = h.run(&[
        "triage",
        "--json",
        "--summary-file",
        unscoped.to_str().unwrap(),
    ]);
    assert_eq!(r2.code, 0, "{}{}", r2.out, r2.err);
    let v2: serde_json::Value = serde_json::from_str(&r2.out).unwrap();
    for g in v2["groups"].as_array().unwrap() {
        assert!(
            g["summary"].is_null(),
            "unscoped summary key must not apply across multiple clients:\n{v2}"
        );
    }

    // A lone scope must not make an unscoped key apply: it may belong to another client.
    let one = LiveHome::new();
    one.report("client-a", "worker+x");
    let stray = one.file(
        "stray.json",
        r#"{"top-level/worker+x/report":"written for client-b"}"#,
    );
    let r3 = one.run(&[
        "triage",
        "--json",
        "--summary-file",
        stray.to_str().unwrap(),
    ]);
    assert_eq!(r3.code, 0, "{}{}", r3.out, r3.err);
    let v3: serde_json::Value = serde_json::from_str(&r3.out).unwrap();
    assert_eq!(v3["groups"].as_array().unwrap().len(), 1, "{v3}");
    assert!(
        v3["groups"][0]["summary"].is_null(),
        "unscoped summary must not land on the only scope in view:
{v3}"
    );

    // TRI-1 route writes one `triage_routed` event per group with scoped subject.
    let routed = h.run(&["triage", "--json", "--route"]);
    assert_eq!(routed.code, 0, "{}{}", routed.out, routed.err);
    let db = h.db();
    let mut st = db
        .prepare("SELECT scope, subject FROM events WHERE kind='triage_routed' ORDER BY scope")
        .unwrap();
    let rows: Vec<(String, String)> = st
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(
        rows,
        vec![
            (
                "client-a".into(),
                "client-a/top-level/worker+x/report".into()
            ),
            (
                "client-b".into(),
                "client-b/top-level/worker+x/report".into()
            ),
        ]
    );
}

#[test]
fn f03_outward_status_unknown_id_prints_requirement_id_and_valid_command() {
    let h = LiveHome::new();
    let r = h.run(&["outward", "status", "--id", "999"]);
    assert_eq!(r.code, 2, "{}{}", r.out, r.err);
    assert!(
        r.err.contains("OUT-1"),
        "expected requirement id OUT-1:\n{}",
        r.err
    );
    assert!(
        r.err.contains("Valid: rolekit "),
        "expected valid command:\n{}",
        r.err
    );
}

#[test]
fn f03_outward_approve_wrong_source_rev_prints_requirement_id_and_valid_command() {
    let h = LiveHome::new();
    let id = h.enqueue("client-a");
    let r = h.run(&["outward", "approve", "--id", &id, "--source-rev", "wrong"]);
    assert_eq!(r.code, 2, "{}{}", r.out, r.err);
    assert!(
        r.err.contains("OUT-1"),
        "expected requirement id OUT-1:\n{}",
        r.err
    );
    assert!(
        r.err.contains("Valid: rolekit "),
        "expected valid command:\n{}",
        r.err
    );
}

#[test]
fn f03_outward_approve_by_session_prints_req_id_and_never_tells_to_drop_session() {
    let h = LiveHome::new();
    h.lease("pm+alpha", "sess-1", "client-a");
    let id = h.enqueue("client-a");
    let r = h.as_session(
        "sess-1",
        &["outward", "approve", "--id", &id, "--source-rev", "rev-1"],
    );
    assert_eq!(r.code, 2, "{}{}", r.out, r.err);
    assert!(
        r.err.contains("DOOR-5"),
        "expected requirement id DOOR-5:\n{}",
        r.err
    );
    assert!(
        r.err.contains("Valid: rolekit "),
        "expected valid command:\n{}",
        r.err
    );
    let lower = r.err.to_ascii_lowercase();
    assert!(
        !lower.contains("rolekit_session")
            && !lower.contains("without")
            && !lower.contains("unset"),
        "refusal must not tell a session to drop ROLEKIT_SESSION:\n{}",
        r.err
    );
}

#[test]
fn f03_outward_enqueue_channel_and_outside_payload_print_req_id_and_valid_command() {
    let h = LiveHome::new();
    let inside = h.file("draft.txt", "hello\n");
    let bad_chan = h.run(&[
        "outward",
        "enqueue",
        "--scope",
        "client-a",
        "--channel",
        "smtp",
        "--source-rev",
        "rev-1",
        "--payload",
        inside.to_str().unwrap(),
    ]);
    assert_eq!(bad_chan.code, 2, "{}{}", bad_chan.out, bad_chan.err);
    assert!(bad_chan.err.contains("OUT-3"), "{}", bad_chan.err);
    assert!(bad_chan.err.contains("Valid: rolekit "), "{}", bad_chan.err);

    let outside_dir = tempfile::tempdir().unwrap();
    let outside_file = outside_dir.path().join("outside.txt");
    std::fs::write(&outside_file, "outside\n").unwrap();
    let outside = h.run(&[
        "outward",
        "enqueue",
        "--scope",
        "client-a",
        "--channel",
        "fake-mail",
        "--source-rev",
        "rev-1",
        "--payload",
        outside_file.to_str().unwrap(),
    ]);
    assert_eq!(outside.code, 2, "{}{}", outside.out, outside.err);
    assert!(outside.err.contains("STO-2"), "{}", outside.err);
    assert!(outside.err.contains("Valid: rolekit "), "{}", outside.err);
}

#[test]
fn b25b_receipt_model_returns_approved_to_pending_approval_on_new_revision() {
    use rolekit::receipt::{Receipt, Status};

    let mut receipt = Receipt::new("r1", "fake-mail", "hello", "rev-1");
    assert!(receipt.approve("hello", "rev-1"));
    assert_eq!(receipt.status, Status::Approved);

    assert!(receipt.update_revision("rev-2"));
    assert_eq!(receipt.status, Status::PendingApproval);
    assert_eq!(receipt.source_revision, "rev-2");

    assert!(!receipt.approve("hello", "rev-1"));
    assert!(receipt.approve("hello", "rev-2"));
    assert_eq!(receipt.status, Status::Approved);
}
