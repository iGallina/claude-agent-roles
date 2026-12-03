use super::*;
use crate::ledger::caller::Caller;
use crate::ledger::{addr, deliver, tick, verbs};

fn busy_world() -> (World, String, String) {
    let w = World::new();
    let (pm_id, pm) = w.bind("pm+x", None, None, SCOPE);
    let (_, kid) = w.bind("worker+a", Some("pm+x"), Some("pm+x"), SCOPE);
    let secret = "SECRET-PAYLOAD-TEXT-9f3";
    let p = w.payload(secret);
    verbs::report(
        &w.l(),
        &Caller::Session(kid.clone()),
        "DONE",
        Some(&p),
        None,
    )
    .unwrap();
    let spec = serde_json::from_str(
        r#"{"options":[{"label":"SECRET-LABEL","effect":"deploy","undo":null}],"recommended":0}"#,
    )
    .unwrap();
    verbs::ask(
        &w.l(),
        &Caller::Session(kid.clone()),
        &spec,
        Some("5m"),
        None,
    )
    .unwrap();
    verbs::escalate(&w.l(), &Caller::Session(kid), &p, None).unwrap();
    verbs::send(&w.l(), &Caller::Operator, "pm+x", &p, None, None).unwrap();
    deliver::deliver(&w.l()).unwrap();
    verbs::ack(&w.l(), &Caller::Session(pm), 1).unwrap();
    tick::tick(&w.at(T0 + 3600)).unwrap();
    (w, secret.into(), pm_id)
}

fn dump(w: &World, skip_table: Option<&str>) -> String {
    let tables: Vec<String> = w
        .conn
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(|r| r.unwrap())
        .collect();
    let mut all = String::new();
    for t in tables.iter().filter(|t| Some(t.as_str()) != skip_table) {
        let mut st = w.conn.prepare(&format!("SELECT * FROM {t}")).unwrap();
        let n = st.column_count();
        let rows = st
            .query_map([], |r| {
                (0..n)
                    .map(|i| {
                        r.get_ref(i).map(|v| match v {
                            rusqlite::types::ValueRef::Text(t) => {
                                String::from_utf8_lossy(t).into_owned()
                            }
                            other => format!("{other:?}"),
                        })
                    })
                    .collect::<Result<Vec<_>, _>>()
            })
            .unwrap();
        for r in rows {
            all.push_str(&r.unwrap().join(" "));
            all.push('\n');
        }
    }
    all
}

#[test]
fn no_payload_text_in_rows() {
    let (w, secret, _) = busy_world();
    assert!(!dump(&w, None).contains(&secret));
    assert!(!dump(&w, None).contains("SECRET-LABEL"));
    assert!(w.n("SELECT COUNT(*) FROM messages WHERE payload_path IS NOT NULL") > 0);
    assert!(
        dump(&w, None).contains("worker+a"),
        "dump reads text columns"
    );
}

#[test]
fn session_id_only_in_leases() {
    let (w, _, pm_id) = busy_world();
    assert!(dump(&w, Some("leases")).find(&pm_id).is_none());
    assert!(dump(&w, None).contains(&pm_id));
    // And no other table has a session-id column.
    let cols: i64 = w
        .conn
        .query_row(
            "SELECT COUNT(*) FROM pragma_table_info('messages') WHERE name LIKE '%session%'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(cols, 0);
}

#[test]
fn each_address_is_role_key() {
    let (w, _, _) = busy_world();
    for (table, col) in [
        ("messages", "from_role"),
        ("messages", "to_role"),
        ("messages", "reply_to_role"),
        ("messages", "spawned_by_role"),
        ("leases", "role_key"),
        ("leases", "reply_to_role"),
        ("leases", "spawned_by_role"),
        ("message_records", "role_key"),
    ] {
        let mut st = w
            .conn
            .prepare(&format!(
                "SELECT {col} FROM {table} WHERE {col} IS NOT NULL"
            ))
            .unwrap();
        for v in st.query_map([], |r| r.get::<_, String>(0)).unwrap() {
            let v = v.unwrap();
            assert!(addr::is_role_key(&v), "{table}.{col} = {v:?}");
        }
    }
}

#[test]
fn empty_scope_refused() {
    let w = World::new();
    let e = w.conn.execute("INSERT INTO leases (role_key, generation, state, scope, updated_at) VALUES ('pm', 1, 'vacant', '', 't')", []);
    assert!(e.is_err());
}
