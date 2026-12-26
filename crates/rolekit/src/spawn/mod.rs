//! Phase 4 spawn admission (SPN-1..8), drills and CLI dispatch.
pub mod admit;
pub mod cli_cmd;
pub mod drill;
pub mod reserve;
pub mod spec;

#[cfg(test)]
mod tests {
    use super::admit::{FIXED_REPORT_LINE, SpawnRequest, admit_spawn};
    use super::spec::{LeaseRow, Origin, RoleSpec, SpawnRoster, insert_active_lease};
    use crate::clock;
    use crate::pools::{Pool, open_test_db, upsert_pool};
    use crate::runner::{Fake, Runner};
    use rusqlite::params;
    use std::collections::BTreeMap;

    fn seed_pool(
        conn: &rusqlite::Connection,
        name: &str,
        provider: &str,
        scope: &str,
        wip_limit: i64,
    ) {
        upsert_pool(
            conn,
            &Pool {
                name: name.into(),
                provider: provider.into(),
                account: "acct-1".into(),
                scope: scope.into(),
                allowed_scopes: vec![scope.into()],
                closed_until: None,
                wip_limit,
                active_wip: 0,
                updated_at: "2026-01-31T12:00:00Z".into(),
            },
        )
        .unwrap();
    }

    #[test]
    fn spn1_worker_spawning_worker_refused_zero_runner_calls() {
        let conn = open_test_db().unwrap();
        let fake = Fake::in_memory();
        let roster = SpawnRoster::default_roster();
        seed_pool(&conn, "pool-a", "provider-a", "client-a", 5);
        let worker_a_sid = fake.spawn(&["role=worker+a".into()]).unwrap();
        insert_active_lease(
            &conn,
            &LeaseRow {
                role_key: "worker+a".into(),
                generation: 1,
                state: "active".into(),
                holder_session_id: Some(worker_a_sid.clone()),
                spawned_by_role: "pm+checkout".into(),
                reply_to_role: "pm+checkout".into(),
                scope: "client-a".into(),
            },
        )
        .unwrap();

        let dir = tempfile::tempdir().unwrap();
        let res = admit_spawn(
            &conn,
            &fake,
            &roster,
            &SpawnRequest {
                role_key: "worker+b".into(),
                caller_session: Some(worker_a_sid),
                scope: Some("client-a".into()),
                pool: Some("pool-a".into()),
                brief_text: "do work".into(),
                operator_origin: None,
                re: None,
                reply_to: None,
                now_secs: clock::parse_rfc3339("2026-01-31T12:00:00Z").unwrap(),
                briefs_dir: dir.path().to_path_buf(),
            },
        )
        .unwrap();
        let refusal = res.unwrap_err();
        assert_eq!(refusal.requirement, "SPN-1");
        assert!(fake.list(&["role=worker+b".into()]).unwrap().is_empty());
    }

    #[test]
    fn spn7_valid_spawn_attaches_labels_origin_and_fixed_report_line() {
        let conn = open_test_db().unwrap();
        let fake = Fake::in_memory();
        let roster = SpawnRoster::default_roster();
        seed_pool(&conn, "pool-a", "provider-a", "client-a", 5);

        let pm_sid = fake.spawn(&["role=pm+checkout".into()]).unwrap();
        insert_active_lease(
            &conn,
            &LeaseRow {
                role_key: "pm+checkout".into(),
                generation: 1,
                state: "active".into(),
                holder_session_id: Some(pm_sid.clone()),
                spawned_by_role: "operator".into(),
                reply_to_role: "operator".into(),
                scope: "client-a".into(),
            },
        )
        .unwrap();
        let parent_origin = Origin {
            who: "owner".into(),
            at: "2026-01-31T11:00:00Z".into(),
            verbatim: "Fix the race in checkout without changing public API.".into(),
            source: "order/42".into(),
        };
        conn.execute(
            "INSERT INTO messages (kind, from_role, to_role, reply_to_role, scope, generation, origin, status, payload_path, created_at)
             VALUES ('delegate', 'operator', 'pm+checkout', 'operator', 'client-a', 1, ?1, 'acked', '/tmp/p.md', '2026-01-31T11:00:00Z')",
            params![serde_json::to_string(&parent_origin).unwrap()],
        )
        .unwrap();

        let dir = tempfile::tempdir().unwrap();
        let accepted = admit_spawn(
            &conn,
            &fake,
            &roster,
            &SpawnRequest {
                role_key: "worker+ok".into(),
                caller_session: Some(pm_sid),
                scope: Some("client-a".into()),
                pool: Some("pool-a".into()),
                brief_text: "Implement the fix.".into(),
                operator_origin: None,
                re: None,
                reply_to: None,
                now_secs: clock::parse_rfc3339("2026-01-31T12:00:00Z").unwrap(),
                briefs_dir: dir.path().to_path_buf(),
            },
        )
        .unwrap()
        .unwrap();

        assert_eq!(accepted.spawned_by_role, "pm+checkout");
        assert_eq!(accepted.scope, "client-a");
        assert_eq!(accepted.origin.as_ref(), Some(&parent_origin));
        assert_eq!(
            accepted.labels,
            vec![
                "role=worker+ok".to_string(),
                "spawned_by_role=pm+checkout".to_string(),
                "scope=client-a".to_string(),
                "pool=pool-a".to_string(),
                "account=acct-1".to_string(),
            ]
        );
        let brief = std::fs::read_to_string(&accepted.brief_path).unwrap();
        assert!(brief.contains(FIXED_REPORT_LINE), "{brief}");
        assert!(brief.contains(&parent_origin.verbatim), "{brief}");
        assert_eq!(
            fake.list(&accepted.labels).unwrap(),
            vec![accepted.session_id]
        );
    }

    #[test]
    fn spn3_provider_b_with_provider_a_option_refused() {
        let conn = open_test_db().unwrap();
        let fake = Fake::in_memory();
        let mut roster = SpawnRoster::default_roster();
        let mut bad_opts = BTreeMap::new();
        bad_opts.insert("thinking_budget".into(), serde_json::json!(4096));
        roster.roles.insert(
            "bad-worker".into(),
            RoleSpec {
                may_spawn: vec![],
                provider: "provider-b".into(),
                allowed_providers: vec!["provider-b".into()],
                model: "model-b1".into(),
                options: bad_opts,
                unattended: true,
                permission_preset: Some("worker".into()),
                allowed_two_way: None,
                scope: Some("client-a".into()),
                max_depth: None,
                pool: None,
                parent: None,
            },
        );
        seed_pool(&conn, "pool-b", "provider-b", "client-a", 5);
        let dir = tempfile::tempdir().unwrap();
        let refusal = admit_spawn(
            &conn,
            &fake,
            &roster,
            &SpawnRequest {
                role_key: "bad-worker+1".into(),
                caller_session: None,
                scope: Some("client-a".into()),
                pool: Some("pool-b".into()),
                brief_text: "test".into(),
                operator_origin: None,
                re: None,
                reply_to: None,
                now_secs: clock::parse_rfc3339("2026-01-31T12:00:00Z").unwrap(),
                briefs_dir: dir.path().to_path_buf(),
            },
        )
        .unwrap()
        .unwrap_err();
        assert_eq!(refusal.requirement, "SPN-3");
    }
}

/// Exact named requirement test for SPN-8 (`cargo test spawn::role_outside_may_spawn_refused`).
#[cfg(test)]
#[test]
fn role_outside_may_spawn_refused() {
    use crate::clock;
    use crate::pools::{Pool, open_test_db, upsert_pool};
    use crate::runner::{Fake, Runner};
    use admit::{SpawnRequest, admit_spawn};
    use spec::{LeaseRow, SpawnRoster, insert_active_lease};

    let conn = open_test_db().unwrap();
    let fake = Fake::in_memory();
    let roster = SpawnRoster::default_roster();
    upsert_pool(
        &conn,
        &Pool {
            name: "pool-a".into(),
            provider: "provider-a".into(),
            account: "acct-1".into(),
            scope: "client-a".into(),
            allowed_scopes: vec!["client-a".into()],
            closed_until: None,
            wip_limit: 5,
            active_wip: 0,
            updated_at: "2026-01-31T12:00:00Z".into(),
        },
    )
    .unwrap();

    // `pm` may_spawn = ["worker", "researcher"], NOT "cos".
    let pm_sid = fake.spawn(&["role=pm+checkout".into()]).unwrap();
    insert_active_lease(
        &conn,
        &LeaseRow {
            role_key: "pm+checkout".into(),
            generation: 1,
            state: "active".into(),
            holder_session_id: Some(pm_sid.clone()),
            spawned_by_role: "operator".into(),
            reply_to_role: "operator".into(),
            scope: "client-a".into(),
        },
    )
    .unwrap();

    let dir = tempfile::tempdir().unwrap();
    let refusal = admit_spawn(
        &conn,
        &fake,
        &roster,
        &SpawnRequest {
            role_key: "cos+shadow".into(),
            caller_session: Some(pm_sid),
            scope: Some("client-a".into()),
            pool: Some("pool-a".into()),
            brief_text: "Model chose cos outside pm.may_spawn".into(),
            operator_origin: None,
            re: None,
            reply_to: None,
            now_secs: clock::parse_rfc3339("2026-01-31T12:00:00Z").unwrap(),
            briefs_dir: dir.path().to_path_buf(),
        },
    )
    .unwrap()
    .unwrap_err();
    assert!(
        refusal.requirement == "SPN-1" || refusal.requirement == "SPN-8",
        "{refusal:?}"
    );
    assert!(fake.list(&["role=cos+shadow".into()]).unwrap().is_empty());
}

/// #36: an operator spawn keeps the roster parent as `reply_to_role`; the caller stays `spawned_by_role`.
#[cfg(test)]
mod operator_reply_to {
    use super::admit::{SpawnRequest, admit_spawn};
    use super::spec::{LeaseRow, SpawnRoster, get_live_lease_by_role, insert_active_lease};
    use crate::clock;
    use crate::pools::{Pool, open_test_db, upsert_pool};
    use crate::runner::{Fake, Runner};

    fn setup() -> (rusqlite::Connection, Fake, SpawnRoster) {
        let conn = open_test_db().unwrap();
        let mut roster = SpawnRoster::default_roster();
        roster.roles.get_mut("worker").unwrap().parent = Some("pm".into());
        upsert_pool(
            &conn,
            &Pool {
                name: "pool-a".into(),
                provider: "provider-a".into(),
                account: "acct-1".into(),
                scope: "client-a".into(),
                allowed_scopes: vec!["client-a".into()],
                closed_until: None,
                wip_limit: 5,
                active_wip: 0,
                updated_at: "2026-01-31T12:00:00Z".into(),
            },
        )
        .unwrap();
        (conn, Fake::in_memory(), roster)
    }

    fn operator_spawn(
        conn: &rusqlite::Connection,
        fake: &Fake,
        roster: &SpawnRoster,
        key: &str,
    ) -> super::admit::SpawnAccepted {
        let dir = tempfile::tempdir().unwrap();
        admit_spawn(
            conn,
            fake,
            roster,
            &SpawnRequest {
                role_key: key.into(),
                caller_session: None,
                scope: Some("client-a".into()),
                pool: Some("pool-a".into()),
                brief_text: "do work".into(),
                operator_origin: None,
                re: None,
                reply_to: None,
                now_secs: clock::parse_rfc3339("2026-01-31T12:00:00Z").unwrap(),
                briefs_dir: dir.path().to_path_buf(),
            },
        )
        .unwrap()
        .unwrap()
    }

    #[test]
    fn operator_spawn_replies_to_live_parent_of_scope() {
        let (conn, fake, roster) = setup();
        let sid = fake.spawn(&["role=pm+checkout".into()]).unwrap();
        insert_active_lease(
            &conn,
            &LeaseRow {
                role_key: "pm+checkout".into(),
                generation: 1,
                state: "active".into(),
                holder_session_id: Some(sid),
                spawned_by_role: "operator".into(),
                reply_to_role: "operator".into(),
                scope: "client-a".into(),
            },
        )
        .unwrap();
        let a = operator_spawn(&conn, &fake, &roster, "worker+t1");
        assert_eq!(a.spawned_by_role, "operator");
        assert_eq!(a.reply_to_role, "pm+checkout");
        let lease = get_live_lease_by_role(&conn, "worker+t1").unwrap().unwrap();
        assert_eq!(lease.spawned_by_role, "operator");
        assert_eq!(lease.reply_to_role, "pm+checkout");
    }

    #[test]
    fn operator_spawn_without_live_parent_replies_to_parent_type() {
        let (conn, fake, roster) = setup();
        let a = operator_spawn(&conn, &fake, &roster, "worker+t1");
        assert_eq!(a.spawned_by_role, "operator");
        assert_eq!(a.reply_to_role, "pm");
        let lease = get_live_lease_by_role(&conn, "worker+t1").unwrap().unwrap();
        assert_eq!(lease.reply_to_role, "pm");
    }

    #[test]
    fn operator_spawn_without_parent_replies_to_operator() {
        let (conn, fake, mut roster) = setup();
        roster.roles.get_mut("worker").unwrap().parent = None;
        let a = operator_spawn(&conn, &fake, &roster, "worker+t1");
        assert_eq!(a.reply_to_role, "operator");
    }

    #[test]
    fn parent_in_other_scope_is_not_chosen() {
        let (conn, fake, roster) = setup();
        let sid = fake.spawn(&["role=pm+other".into()]).unwrap();
        insert_active_lease(
            &conn,
            &LeaseRow {
                role_key: "pm+other".into(),
                generation: 1,
                state: "active".into(),
                holder_session_id: Some(sid),
                spawned_by_role: "operator".into(),
                reply_to_role: "operator".into(),
                scope: "client-b".into(),
            },
        )
        .unwrap();
        let a = operator_spawn(&conn, &fake, &roster, "worker+t1");
        assert_eq!(a.reply_to_role, "pm");
    }
}
