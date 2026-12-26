//! What the tick job reads from outside the store: the sessions of the lease holders, for the two
//! watch rules, and the state of the pull requests of the open items.
use super::prompts::{Record, Session};
use super::watch::Coordinator;
use super::{Config, PrState, store};
use crate::error::Res;
use crate::leases;
use crate::ledger::cli::FileRoster;
use crate::ledger::traits::RosterView;
use crate::ledger::{addr, db};
use crate::runner::Runner;
use rusqlite::Connection;
use std::path::Path;
use std::time::Duration;

/// A prompt or a session this old is no longer waiting.
const MAX_AGE: f64 = 86400.0;
/// Seconds between two looks at one pull request, the most looks of one run, and the time limit of
/// one look.
const PR_EVERY: f64 = 300.0;
const PR_AT_ONCE: usize = 10;
const PR_LIMIT: Duration = Duration::from_secs(20);

/// The roles of the active leases.
fn held(conn: &Connection) -> Res<Vec<String>> {
    let mut st = conn
        .prepare("SELECT role_key FROM leases WHERE state = 'active' ORDER BY role_key")
        .map_err(db)?;
    st.query_map([], |r| r.get(0))
        .map_err(db)?
        .collect::<Result<_, _>>()
        .map_err(db)
}

fn recent(record: &Record, now: f64) -> bool {
    match record {
        Record::Prompt { at, .. } | Record::Blocked { at, .. } => now - at <= MAX_AGE,
        Record::Answer { .. } | Record::LimitStop => true,
    }
}

/// Coordinators are the holders of a role that may spawn. The one above a holder is the holder of
/// its `reply_to_role`, else of its roster parent. Sessions are those that are not in a turn.
pub(super) fn look(
    conn: &Connection,
    home: &Path,
    runner: &dyn Runner,
    now: f64,
) -> Res<(Vec<Coordinator>, Vec<Session>)> {
    let roster = crate::state::Roster::load(home)?;
    let parents = FileRoster::load(home)?;
    let mut coordinators = Vec::new();
    let mut sessions = Vec::new();
    for role in held(conn)? {
        let Some(lease) = leases::active(conn, &role)? else {
            continue;
        };
        let Some(id) = lease.holder_session_id.clone() else {
            continue;
        };
        // A runner that fails says nothing: the watch state of the session stays.
        let view = runner.view(&id).ok().flatten();
        let title = view
            .as_ref()
            .and_then(|v| v.title.clone())
            .unwrap_or_else(|| role.clone());
        let spawns = roster
            .roles
            .get(addr::role_type(&role))
            .is_some_and(|r| !r.may_spawn.is_empty());
        if spawns {
            let above = lease
                .reply_to_role
                .clone()
                .or_else(|| parents.parent(&role));
            let supervisor = match above {
                Some(a) => leases::active(conn, &a)?
                    .and_then(|l| l.holder_session_id)
                    .filter(|s| *s != id),
                None => None,
            };
            coordinators.push(Coordinator {
                id: id.clone(),
                title: title.clone(),
                running: view.as_ref().is_some_and(|v| v.running),
                permissions: view.as_ref().and_then(|v| v.permissions.clone()),
                open_calls: view.as_ref().and_then(|v| v.open_calls.clone()),
                supervisor,
            });
        }
        let Some(view) = view else {
            continue;
        };
        let old = view.last_activity.is_some_and(|a| now - a > MAX_AGE);
        if let Some(records) = view.records.filter(|_| !view.running && !old) {
            sessions.push(Session {
                id,
                title,
                running: false,
                idle_since: view.idle_since,
                records: records.into_iter().filter(|r| recent(r, now)).collect(),
            });
        }
    }
    Ok((coordinators, sessions))
}

/// The state that `gh` reports; `None`: it could not say.
fn pr_state(reference: &str) -> Option<String> {
    let (slug, number) = reference.split_once('#')?;
    let gh = std::env::var("ROLEKIT_GH_BIN")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "gh".into());
    let url = format!("https://github.com/{slug}/pull/{number}");
    let args = ["pr", "view", &url, "--json", "state"];
    let (status, out, _) = crate::adapters::paseo::timed(&gh, &args, PR_LIMIT).ok()??;
    if !status.success() {
        return None;
    }
    let v: serde_json::Value = serde_json::from_slice(&out).ok()?;
    v.get("state")?.as_str().map(String::from)
}

/// Looks at the pull requests of the open items, those seen longest ago first, with no lock held.
pub(super) fn pull_requests(conn: &Connection, config: &Config, now: f64) -> Res<()> {
    let mut due = store::open_prs(conn, config)?;
    due.retain(|(_, seen)| seen.is_none_or(|at| now - at >= PR_EVERY));
    due.sort_by(|a, b| a.1.unwrap_or(0.0).total_cmp(&b.1.unwrap_or(0.0)));
    let found: Vec<(String, String)> = due
        .into_iter()
        .take(PR_AT_ONCE)
        .filter_map(|(r, _)| pr_state(&r).map(|state| (r, state)))
        .collect();
    if found.is_empty() {
        return Ok(());
    }
    store::update(conn, config, |engine| {
        for (reference, state) in &found {
            engine.set_pr(reference, PrState::new(state, now));
        }
        Ok(())
    })
}
