//! A `digest.json` that does not load refuses only an `answer` that gives a closing flag. Every
//! other answer leaves, and the alarm of the file is printed.
mod common;
use common::{Box_, T0};
use rolekit::leases;
use rolekit::runner::{Fake, Runner};

const ASKER: &str = "task-worker+alpha";
const DESK: &str = "owner-desk";

/// An ask to the desk, and a malformed `digest.json`.
fn asked() -> (Box_, String, String) {
    let b = Box_::sandbox();
    std::fs::write(b.path().join("digest.json"), "{not json").unwrap();
    let sid = Fake::persisted(b.path())
        .unwrap()
        .spawn(&[format!("role={DESK}")])
        .unwrap();
    let conn = b.db();
    leases::vacate(&conn, DESK, T0).unwrap();
    leases::bind(
        &conn,
        &leases::Bind {
            role_key: DESK,
            session_id: &sid,
            spawned_by_role: None,
            reply_to_role: None,
            scope: "alpha",
        },
        T0,
    )
    .unwrap();
    conn.execute(
        "INSERT INTO messages (kind, from_role, to_role, scope, generation, status, created_at)
         VALUES ('ask', ?1, ?2, 'alpha', 1, 'delivered', ?3)",
        rusqlite::params![ASKER, DESK, T0],
    )
    .unwrap();
    let id = conn.last_insert_rowid().to_string();
    (b, sid, id)
}

fn answer(b: &Box_, sid: &str, id: &str, flags: &[&str]) -> common::Run {
    let payload = b.path().join("a.md");
    std::fs::write(&payload, "the blue one").unwrap();
    let mut args = vec!["answer", "--id", id, "--payload", payload.to_str().unwrap()];
    args.extend(flags);
    b.run_at(T0, &args, &[("ROLEKIT_SESSION", sid)])
}

#[test]
fn a_plain_answer_leaves_and_shows_the_alarm() {
    let (b, sid, id) = asked();
    let r = answer(&b, &sid, &id, &[]);
    assert_eq!(r.code, 0, "{} {}", r.out, r.err);
    assert!(r.out.starts_with("row "), "{}", r.out);
    assert!(r.err.contains("ALARM digest-config"), "{}", r.err);
}

#[test]
fn a_closing_flag_is_refused() {
    let (b, sid, id) = asked();
    let r = answer(&b, &sid, &id, &["--keep-open"]);
    assert_ne!(r.code, 0, "{}", r.out);
    assert!(r.err.contains("digest.json"), "{}", r.err);
}
