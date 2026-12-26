//! Reserve, send, commit: no lock is held while the digest goes out, a repeat carries the same
//! delivery id, and a failed send waits before the next try.
mod digest_support;
use digest_support::{Fake, T0, msg};
use rolekit::digest::store::{add, fallback, tick};
use rolekit::digest::{Alert, Config, Host, Route, SendError};
use rusqlite::Connection;
use std::path::{Path, PathBuf};

fn disk() -> (tempfile::TempDir, Connection) {
    let dir = tempfile::tempdir().unwrap();
    let conn = Connection::open(dir.path().join("rolekit.db")).unwrap();
    rolekit::db::migrate(&conn).unwrap();
    (dir, conn)
}

fn put(conn: &Connection, dir: &Path, id: &str, at: f64, text: &str) {
    let mut m = msg(id, at, "alpha", Some(id), "blocked", text);
    m.path = dir.join(format!("{id}.md")).display().to_string();
    std::fs::write(&m.path, text).unwrap();
    add(conn, &Config::default(), &m).unwrap();
}

/// A host that records `(delivery id, text)` and can add a row, or die, during the send.
#[derive(Default)]
struct Live {
    sent: Vec<(String, String)>,
    dies: bool,
    adds: Option<PathBuf>,
}

impl Host for Live {
    fn free(&mut self) -> bool {
        true
    }
    fn send(&mut self, _text: &str, _route: Route) -> Result<(), String> {
        Ok(())
    }
    fn send_digest(&mut self, id: &str, text: &str, _route: Route) -> Result<(), SendError> {
        self.sent.push((id.to_string(), text.to_string()));
        if let Some(dir) = self.adds.take() {
            let other = Connection::open(dir.join("rolekit.db")).unwrap();
            other
                .busy_timeout(std::time::Duration::from_millis(10))
                .unwrap();
            put(&other, &dir, "late", T0 + 1.0, "arrived during the send");
        }
        assert!(!self.dies, "the process dies after the send");
        Ok(())
    }
    fn alert(&mut self, _alert: &Alert) -> bool {
        true
    }
    fn log(&mut self, _line: &str) {}
}

#[test]
fn a_row_added_during_the_send_goes_in_the_next_digest() {
    let (dir, conn) = disk();
    put(&conn, dir.path(), "first", T0, "first words");
    let mut host = Live {
        adds: Some(dir.path().to_path_buf()),
        ..Live::default()
    };
    tick(&conn, &Config::default(), T0, None, &mut host).unwrap();
    assert!(host.sent[0].1.contains("first words"));
    tick(&conn, &Config::default(), T0 + 60.0, None, &mut host).unwrap();
    assert_eq!(host.sent.len(), 2, "{:?}", host.sent);
    assert!(host.sent[1].1.contains("arrived during the send"));
    assert!(
        !host.sent[1].1.contains("first words"),
        "{}",
        host.sent[1].1
    );
    assert_ne!(host.sent[0].0, host.sent[1].0);
}

#[test]
fn a_tick_that_dies_after_the_send_repeats_it_with_the_same_id() {
    let (dir, conn) = disk();
    put(&conn, dir.path(), "first", T0, "first words");
    let mut host = Live {
        dies: true,
        ..Live::default()
    };
    let died = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        tick(&conn, &Config::default(), T0, None, &mut host)
    }));
    assert!(died.is_err());
    host.dies = false;
    // The send may still be running: a second tick leaves it alone.
    tick(&conn, &Config::default(), T0 + 60.0, None, &mut host).unwrap();
    assert_eq!(host.sent.len(), 1);
    tick(&conn, &Config::default(), T0 + 600.0, None, &mut host).unwrap();
    assert_eq!(host.sent.len(), 2);
    assert_eq!(host.sent[1], host.sent[0]);
    tick(&conn, &Config::default(), T0 + 660.0, None, &mut host).unwrap();
    assert_eq!(host.sent.len(), 2, "settled: {:?}", host.sent);
}

#[test]
fn a_failed_send_waits_and_the_alarm_names_the_last_error_line() {
    #[derive(Default)]
    struct Down(Vec<(String, Route)>, usize);
    impl Host for Down {
        fn free(&mut self) -> bool {
            true
        }
        fn send(&mut self, text: &str, route: Route) -> Result<(), String> {
            self.0.push((text.to_string(), route));
            if route == Route::Plain {
                return Ok(());
            }
            self.1 += 1;
            Err("usage: send [-h]\nsend: error: no such agent\n".into())
        }
        fn alert(&mut self, _alert: &Alert) -> bool {
            true
        }
        fn log(&mut self, _line: &str) {}
    }
    let (dir, conn) = disk();
    put(&conn, dir.path(), "first", T0, "first words");
    let mut host = Down::default();
    for minute in 0..10 {
        tick(
            &conn,
            &Config::default(),
            T0 + 60.0 * f64::from(minute),
            None,
            &mut host,
        )
        .unwrap();
    }
    assert_eq!(host.1, 1, "no retry inside ten minutes");
    let alarm = &host.0.iter().find(|s| s.1 == Route::Plain).unwrap().0;
    assert!(alarm.contains("send: error: no such agent"), "{alarm}");
    assert!(!alarm.contains("usage:"), "{alarm}");
    assert!(alarm.contains("every 10 min"), "{alarm}");
    tick(&conn, &Config::default(), T0 + 600.0, None, &mut host).unwrap();
    assert_eq!(host.1, 2);
    assert_eq!(host.0.iter().filter(|s| s.1 == Route::Plain).count(), 1);
}

#[test]
fn one_corrupt_episode_alarms_once_across_fallback_and_tick() {
    let (dir, conn) = disk();
    let config = Config::default();
    let health = dir.path().join("digest-health.json");
    let corrupt = || {
        conn.execute(
            "INSERT OR REPLACE INTO digest_state (id, json) VALUES (1, 'not json')",
            [],
        )
        .unwrap();
    };
    corrupt();
    let mut host = Fake::default();
    fallback(&conn, &config, &health, &[], T0, &mut host).unwrap();
    tick(&conn, &config, T0, None, &mut host).unwrap();
    assert_eq!(host.sends.len(), 1);
    // Repaired, a good tick, corrupt again: a new episode.
    conn.execute("UPDATE digest_state SET json = '{}' WHERE id = 1", [])
        .unwrap();
    tick(&conn, &config, T0, None, &mut host).unwrap();
    corrupt();
    tick(&conn, &config, T0, None, &mut host).unwrap();
    assert_eq!(host.sends.len(), 2);
}

#[test]
fn a_send_with_no_known_outcome_is_repeated_under_its_id() {
    #[derive(Default)]
    struct Slow(Vec<(String, String)>);
    impl Host for Slow {
        fn free(&mut self) -> bool {
            true
        }
        fn send(&mut self, _text: &str, _route: Route) -> Result<(), String> {
            Ok(())
        }
        fn send_digest(&mut self, id: &str, text: &str, _route: Route) -> Result<(), SendError> {
            self.0.push((id.into(), text.into()));
            match self.0.len() {
                1 => Err(SendError::Unknown("timed out".into())),
                _ => Ok(()),
            }
        }
        fn alert(&mut self, _alert: &Alert) -> bool {
            true
        }
        fn log(&mut self, _line: &str) {}
    }
    let (dir, conn) = disk();
    put(&conn, dir.path(), "first", T0, "first words");
    let mut host = Slow::default();
    for minute in [0.0, 5.0, 11.0, 30.0] {
        tick(
            &conn,
            &Config::default(),
            T0 + 60.0 * minute,
            None,
            &mut host,
        )
        .unwrap();
    }
    assert_eq!(host.0.len(), 2, "{:?}", host.0);
    assert_eq!(host.0[0], host.0[1]);
}
