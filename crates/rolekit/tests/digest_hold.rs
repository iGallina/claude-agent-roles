//! The hold ceiling of the digest role: `hold_max` in `digest.json`. With no key, the ceiling of
//! the wake table stays. With `"none"`, nothing is sent into a turn, however long it is.
mod common;
use common::{Box_, T0};
use rolekit::leases;
use rolekit::runner::{Fake, Runner};

const DESK: &str = "owner-desk";

fn at(min: i64) -> String {
    let t = rolekit::clock::parse_rfc3339(T0).unwrap() + min * 60;
    rolekit::clock::rfc3339(t)
}

/// A busy desk with one ask queued.
fn busy_desk(config: &str) -> (Box_, String) {
    let b = Box_::sandbox();
    std::fs::write(b.path().join("digest.json"), config).unwrap();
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
    state(&b, "running", 0);
    conn.execute(
        "INSERT INTO messages (kind, from_role, to_role, scope, generation, status, created_at)
         VALUES ('ask', 'task-worker+alpha', ?1, 'alpha', 1, 'queued', ?2)",
        rusqlite::params![DESK, T0],
    )
    .unwrap();
    (b, sid)
}

fn state(b: &Box_, word: &str, min: i64) {
    let r = b.run_at(&at(min), &["state", DESK, word, "--generation", "1"], &[]);
    assert_eq!(r.code, 0, "{} {}", r.out, r.err);
}

fn tick(b: &Box_, min: i64) -> String {
    let r = b.run_at(&at(min), &["digest", "tick"], &[]);
    assert_eq!(r.code, 0, "{} {}", r.out, r.err);
    r.out
}

fn inbox(b: &Box_, sid: &str) -> usize {
    Fake::persisted(b.path()).unwrap().inbox(sid).len()
}

#[test]
fn with_no_ceiling_a_three_hour_turn_gets_one_alert_and_no_send() {
    let (b, sid) = busy_desk(r#"{"role":"owner-desk","hold_max":"none"}"#);
    let mut log = String::new();
    for min in [0, 59, 61, 119, 121, 179] {
        log.push_str(&tick(&b, min));
        assert_eq!(inbox(&b, &sid), 0, "minute {min}");
    }
    assert_eq!(log.matches("digest: held alert").count(), 1, "{log}");
    state(&b, "idle", 180);
    tick(&b, 181);
    assert_eq!(inbox(&b, &sid), 1);
}

#[test]
fn with_no_key_the_wake_table_ceiling_stays() {
    let (b, sid) = busy_desk(r#"{"role":"owner-desk"}"#);
    tick(&b, 119);
    assert_eq!(inbox(&b, &sid), 0);
    tick(&b, 121);
    assert_eq!(inbox(&b, &sid), 1);
}

#[test]
fn a_duration_sets_the_ceiling_of_the_digest_role() {
    let (b, sid) = busy_desk(r#"{"role":"owner-desk","hold_max":"3h"}"#);
    tick(&b, 121);
    assert_eq!(inbox(&b, &sid), 0);
    tick(&b, 181);
    assert_eq!(inbox(&b, &sid), 1);
}

#[test]
fn a_word_that_is_no_duration_is_a_bad_config() {
    let (b, _) = busy_desk(r#"{"role":"owner-desk","hold_max":"never"}"#);
    let r = b.run_at(&at(1), &["digest", "tick"], &[]);
    assert_ne!(r.code, 0, "{}", r.out);
    assert!(r.err.contains("hold_max"), "{}", r.err);
}
