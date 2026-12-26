//! The real entry point of the digest: state in the store, the model called before any lock, a
//! heartbeat written only on success, and no payload text in a row (STO-4).
mod digest_support;
use digest_support::{Fake, T0, msg};
use rolekit::digest::store::{add, fallback, tick, update};
use rolekit::digest::{Alert, Answer, BatchRow, Config, Host, Model, Route};
use rusqlite::Connection;
use std::path::PathBuf;

struct Probe {
    db: PathBuf,
    calls: usize,
    locked: bool,
}

impl Model for Probe {
    fn join(&mut self, _batch: &[BatchRow]) -> Result<Answer, String> {
        self.calls += 1;
        let other = Connection::open(&self.db).unwrap();
        other
            .busy_timeout(std::time::Duration::from_millis(10))
            .unwrap();
        self.locked = other.execute_batch("BEGIN IMMEDIATE; ROLLBACK").is_err();
        Err("timeout".into())
    }
}

#[test]
fn the_model_runs_before_the_lock_and_no_payload_text_is_stored() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("rolekit.db");
    let conn = Connection::open(&db).unwrap();
    rolekit::db::migrate(&conn).unwrap();
    for id in ["m1", "m2"] {
        let mut m = msg(id, T0, "alpha", Some(id), "blocked", "secret payload words");
        m.path = dir.path().join(format!("{id}.md")).display().to_string();
        std::fs::write(&m.path, &m.text).unwrap();
        add(&conn, &Config::default(), &m).unwrap();
    }
    let mut model = Probe {
        db: db.clone(),
        calls: 0,
        locked: true,
    };
    let mut host = Fake::default();
    tick(&conn, &Config::default(), T0, Some(&mut model), &mut host).unwrap();
    assert_eq!(model.calls, 1);
    assert!(!model.locked, "the model call holds no write lock");
    assert!(
        host.sends[0].0.contains("secret payload words"),
        "code grouping in the same tick"
    );
    let state: String = conn
        .query_row("SELECT json FROM digest_state", [], |r| r.get(0))
        .unwrap();
    assert!(!state.contains("secret payload"), "{state}");
    assert!(state.contains("\"beat\":1"), "{state}");
}

#[test]
fn a_corrupt_state_alarms_once_and_delivers_nothing() {
    let conn = rolekit::db::open_memory().unwrap();
    conn.execute(
        "INSERT INTO digest_state (id, json) VALUES (1, 'not json')",
        [],
    )
    .unwrap();
    let mut host = Fake::default();
    for _ in 0..3 {
        tick(&conn, &Config::default(), T0, None, &mut host).unwrap();
    }
    assert_eq!(host.sends.len(), 1);
    assert!(host.sends[0].0.starts_with("ALARM:"));
}

#[test]
fn a_close_and_the_stale_tick_reach_the_stored_state() {
    let dir = tempfile::tempdir().unwrap();
    let conn = Connection::open(dir.path().join("rolekit.db")).unwrap();
    rolekit::db::migrate(&conn).unwrap();
    let config = Config::default();
    let health = dir.path().join("digest-health.json");
    let mut m = msg("m1", T0, "alpha", Some("job"), "report", "words");
    m.path = dir.path().join("m1.md").display().to_string();
    std::fs::write(&m.path, &m.text).unwrap();
    add(&conn, &config, &m).unwrap();
    let mut host = Fake::default();
    tick(&conn, &config, T0, None, &mut host).unwrap();

    // A hung tick holds the write lock: the fallback reads and sends all the same.
    let other = Connection::open(dir.path().join("rolekit.db")).unwrap();
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    for i in 0..10 {
        fallback(
            &conn,
            &config,
            &health,
            &[],
            T0 + f64::from(i) * 120.0,
            &mut host,
        )
        .unwrap();
    }
    other.execute_batch("ROLLBACK").unwrap();
    assert_eq!(host.sends.len(), 1);
    assert!(host.sends[0].0.contains("ungrouped"), "{}", host.sends[0].0);

    let id = update(&conn, &config, |e| Ok(e.open_items()[0].0.clone())).unwrap();
    update(&conn, &config, |e| e.close(std::slice::from_ref(&id))).unwrap();
    assert!(
        update(&conn, &config, |e| Ok(e.open_items()))
            .unwrap()
            .is_empty()
    );
}

fn disk() -> (tempfile::TempDir, Connection) {
    let dir = tempfile::tempdir().unwrap();
    let conn = Connection::open(dir.path().join("rolekit.db")).unwrap();
    rolekit::db::migrate(&conn).unwrap();
    (dir, conn)
}

#[test]
fn rows_that_share_a_payload_keep_their_own_results() {
    let (dir, conn) = disk();
    let config = Config::default();
    let shared = dir.path().join("abc-note.md").display().to_string();
    std::fs::write(&shared, "same words").unwrap();
    for (id, result) in [
        ("m1", Some("Need key A")),
        ("m2", Some("Need key B")),
        ("m3", None),
    ] {
        let mut m = msg(id, T0, "alpha", Some(id), "blocked", "same words");
        m.path = shared.clone();
        m.result = result.map(Into::into);
        add(&conn, &config, &m).unwrap();
    }
    // A repeated id changes nothing, the result included.
    let mut again = msg("m1", T0, "alpha", Some("m1"), "blocked", "same words");
    again.path = shared.clone();
    again.result = Some("Changed".into());
    add(&conn, &config, &again).unwrap();
    let mut host = Fake::default();
    tick(&conn, &config, T0, None, &mut host).unwrap();
    let d = &host.sends[0].0;
    assert!(d.contains("Need key A") && d.contains("Need key B"), "{d}");
    assert_eq!(d.matches("Need key B").count(), 1, "{d}");
    assert!(!d.contains("Changed"), "{d}");
}

#[test]
fn a_row_with_no_payload_file_renders_from_its_envelope() {
    let (dir, conn) = disk();
    let config = Config::default();
    for (id, task) in [("c-ask-1", None), ("c-ask-2", Some("job"))] {
        let mut m = msg(id, T0, "alpha", task, "ask", "");
        m.path = String::new();
        add(&conn, &config, &m).unwrap();
    }
    let mut host = Fake::default();
    let health = dir.path().join("digest-health.json");
    for i in 0..10 {
        let at = T0 + f64::from(i) * 120.0;
        fallback(&conn, &config, &health, &[], at, &mut host).unwrap();
    }
    tick(&conn, &config, T0 + 1200.0, None, &mut host).unwrap();
    tick(&conn, &config, T0 + 1200.0 + 3600.0, None, &mut host).unwrap();
    assert_eq!(host.sends.len(), 3, "fallback, digest, second call");
    for (text, _) in &host.sends {
        assert!(!text.contains("(empty message)"), "{text}");
        assert!(!text.contains("[]"), "{text}");
        for id in ["c-ask-1", "c-ask-2"] {
            assert!(text.contains(&format!("row {id}")), "{id}: {text}");
        }
    }
}

#[test]
fn the_fallback_alarms_a_corrupt_state_once_under_a_held_lock() {
    let (dir, conn) = disk();
    let config = Config::default();
    let health = dir.path().join("digest-health.json");
    let put = |json: &str| {
        conn.execute(
            "INSERT OR REPLACE INTO digest_state (id, json) VALUES (1, ?1)",
            [json],
        )
        .unwrap();
    };
    put("not json");
    let mut host = Fake::default();
    let other = Connection::open(dir.path().join("rolekit.db")).unwrap();
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    for _ in 0..3 {
        fallback(&conn, &config, &health, &[], T0, &mut host).unwrap();
    }
    assert_eq!(
        host.sends.len(),
        1,
        "one alarm while a hung tick holds the lock"
    );
    other.execute_batch("ROLLBACK").unwrap();
    // Repaired, then corrupt again: a new episode, one new alarm.
    put("{}");
    fallback(&conn, &config, &health, &[], T0, &mut host).unwrap();
    put("not json");
    for _ in 0..2 {
        fallback(&conn, &config, &health, &[], T0, &mut host).unwrap();
    }
    assert_eq!(host.sends.len(), 2);
}

/// Records whether the write lock is held while the alarm goes out.
struct LockProbe {
    db: PathBuf,
    held: Vec<bool>,
}

impl Host for LockProbe {
    fn free(&mut self) -> bool {
        true
    }
    fn send(&mut self, _text: &str, _route: Route) -> Result<(), String> {
        let other = Connection::open(&self.db).unwrap();
        other
            .busy_timeout(std::time::Duration::from_millis(10))
            .unwrap();
        self.held
            .push(other.execute_batch("BEGIN IMMEDIATE; ROLLBACK").is_err());
        Ok(())
    }
    fn alert(&mut self, _alert: &Alert) -> bool {
        true
    }
    fn log(&mut self, _line: &str) {}
}

#[test]
fn a_tick_sends_the_corrupt_alarm_under_the_write_lock() {
    let (dir, conn) = disk();
    conn.execute(
        "INSERT INTO digest_state (id, json) VALUES (1, 'not json')",
        [],
    )
    .unwrap();
    let mut host = LockProbe {
        db: dir.path().join("rolekit.db"),
        held: vec![],
    };
    for _ in 0..2 {
        tick(&conn, &Config::default(), T0, None, &mut host).unwrap();
    }
    assert_eq!(host.held, [true]);
}

#[test]
fn the_list_every_digest_names_is_written_and_follows_a_close() {
    let (dir, conn) = disk();
    let config = Config::default();
    let path = dir.path().join("abc-ask.md");
    std::fs::write(&path, "Need the widget key").unwrap();
    let mut m = msg("m1", T0, "alpha", Some("job"), "blocked", "");
    m.path = path.display().to_string();
    add(&conn, &config, &m).unwrap();
    let mut host = Fake::default();
    tick(&conn, &config, T0, None, &mut host).unwrap();
    let list = dir.path().join(&config.list_path);
    let read = || std::fs::read_to_string(&list).unwrap_or_default();
    assert!(read().contains("Need the widget key"), "{}", read());
    // The reader is in another directory: the digest names the whole path.
    let named = format!("Full list: {}", list.canonicalize().unwrap().display());
    assert!(host.sends[0].0.contains(&named), "{}", host.sends[0].0);
    update(&conn, &config, |e| e.close_by_row("m1", T0).map(drop)).unwrap();
    assert!(read().contains("0 open"), "{}", read());
}

#[test]
fn a_payload_with_a_bad_byte_keeps_its_text() {
    let (dir, conn) = disk();
    let config = Config::default();
    let path = dir.path().join("abc-log.md");
    std::fs::write(&path, b"Build broke at step four \xff").unwrap();
    let mut m = msg("m1", T0, "alpha", Some("job"), "blocked", "");
    m.path = path.display().to_string();
    add(&conn, &config, &m).unwrap();
    let mut host = Fake::default();
    tick(&conn, &config, T0, None, &mut host).unwrap();
    assert!(
        host.sends[0].0.contains("Build broke at step four"),
        "{}",
        host.sends[0].0
    );
}

#[test]
fn a_state_from_before_a_new_field_still_loads() {
    let (_dir, conn) = disk();
    conn.execute(
        "INSERT INTO digest_state (id, json) VALUES (1, ?1)",
        [r#"{"rows":[{"id":"m1"}],"items":[{"id":"i1"}]}"#],
    )
    .unwrap();
    update(&conn, &Config::default(), |_| Ok(())).unwrap();
}
