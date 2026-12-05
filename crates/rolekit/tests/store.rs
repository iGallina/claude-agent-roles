//! The SQLite store: WAL, scope, append-only events (STO-1 to STO-3).
mod common;
use common::*;

mod store {
    use super::*;

    #[test]
    fn one_wal_file() {
        let b = Box_::bare();
        assert_eq!(b.run(&["init"]).code, 0);
        let mode: String = b
            .db()
            .query_row("PRAGMA journal_mode", [], |r| r.get(0))
            .unwrap();
        assert_eq!(mode, "wal");
        let dbs: Vec<_> = std::fs::read_dir(b.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n.ends_with(".db"))
            .collect();
        assert_eq!(dbs, vec!["rolekit.db"]);
        // The mode is stored in the file: a second init keeps it.
        assert_eq!(b.run(&["init"]).code, 0);
    }

    #[test]
    fn init_makes_the_two_tables_and_marks_only_a_sandbox() {
        let b = Box_::bare();
        assert_eq!(b.run(&["init"]).code, 0);
        assert!(!b.path().join(".sandbox").exists());
        // G-01: a live home is never turned into a sandbox.
        assert_eq!(b.run(&["init", "--sandbox"]).code, 2);
        assert!(!b.path().join(".sandbox").exists());
        let s = Box_::bare();
        assert_eq!(s.run(&["init", "--sandbox"]).code, 0);
        assert!(s.path().join(".sandbox").exists());
        let n: i64 = b
            .db()
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE name IN ('monitors','events')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 2);
    }

    #[test]
    fn scope_not_empty() {
        let b = Box_::sandbox();
        let r = b.run(&[
            "monitor",
            "register",
            "m",
            "--scope",
            "",
            "--interval",
            "300",
            "--late-after",
            "3",
        ]);
        assert_eq!(r.code, 2);
        assert!(r.err.contains("STO-2"), "{}", r.err);
        // The store refuses an empty scope even when a caller skips the command.
        let db = b.db();
        assert!(db.execute("INSERT INTO monitors (name, scope, interval_secs, late_after, state, canary_required, repeat_count, updated_at) VALUES ('x','',1,1,'ok',0,0,'t')", []).is_err());
        assert!(db.execute("INSERT INTO events (scope, kind, subject, detail_json, created_at) VALUES ('','k','s','{}','t')", []).is_err());
    }

    #[test]
    fn events_append_only() {
        let b = Box_::sandbox();
        b.run(&[
            "monitor",
            "register",
            "m",
            "--scope",
            "default",
            "--interval",
            "300",
            "--late-after",
            "3",
        ]);
        let db = b.db();
        let (n, first_kind): (i64, String) = db
            .query_row(
                "SELECT (SELECT count(*) FROM events), kind FROM events ORDER BY id LIMIT 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert!(n >= 1);
        let upd_err = db
            .execute("UPDATE events SET kind='x'", [])
            .unwrap_err()
            .to_string();
        assert!(
            upd_err.contains("STO-3"),
            "unexpected update error: {upd_err}"
        );
        let del_err = db
            .execute("DELETE FROM events", [])
            .unwrap_err()
            .to_string();
        assert!(
            del_err.contains("STO-3"),
            "unexpected delete error: {del_err}"
        );
        let (after, kind_after): (i64, String) = db
            .query_row(
                "SELECT (SELECT count(*) FROM events), kind FROM events ORDER BY id LIMIT 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(n, after);
        assert_eq!(first_kind, kind_after);
    }

    #[test]
    fn a_refusal_leaves_an_event() {
        let b = Box_::sandbox();
        let r = b.run(&["beat", "nobody", "--fail", "--reason", "x"]);
        assert_eq!(r.code, 2);
        assert_eq!(b.event_kinds(), vec!["refused"]);
    }
}

mod db {
    #[test]
    fn migrate_applies_each_fragment_once() {
        let conn = rolekit::db::open_memory().unwrap();
        rolekit::db::migrate(&conn).unwrap();
        let n: i64 = conn
            .query_row("SELECT count(*) FROM schema_migrations", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, rolekit::db::MIGRATIONS.len() as i64);
        conn.execute(
            "INSERT INTO events (scope, kind, subject, created_at) VALUES ('s','k','x','t')",
            [],
        )
        .unwrap();
    }

    #[test]
    fn insert_or_replace_cannot_overwrite_an_event() {
        let conn = rolekit::db::open_memory().unwrap();
        rolekit::db::migrate(&conn).unwrap();
        conn.execute(
            "INSERT INTO events (id, scope, kind, subject, created_at) VALUES (7,'s','k','x','t')",
            [],
        )
        .unwrap();
        let err = conn
            .execute(
                "INSERT OR REPLACE INTO events (id, scope, kind, subject, created_at) VALUES (7,'s','k2','y','t')",
                [],
            )
            .expect_err("STO-3: a replace must abort")
            .to_string();
        assert!(err.contains("STO-3"), "{err}");
        let kind: String = conn
            .query_row("SELECT kind FROM events WHERE id = 7", [], |r| r.get(0))
            .unwrap();
        assert_eq!(kind, "k");
    }
}
