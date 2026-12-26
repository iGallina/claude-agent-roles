//! What the tick job reads from outside the store: the sessions of the lease holders, for the two
//! watch rules, and the state of the pull requests of the open items.
use super::prompts::{Record, Session};
use super::stops::Under;
use super::watch::{Coordinator, SessionView};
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

/// What one look at the lease holders found.
#[derive(Default)]
pub(super) struct Feed {
    pub coordinators: Vec<Coordinator>,
    /// Those that are not in a turn.
    pub sessions: Vec<Session>,
    /// The coordinators that report to the digest role.
    pub under: Vec<Under>,
}

/// Coordinators are the holders of a role that may spawn. The one above a holder is the holder of
/// its `reply_to_role`, else of its roster parent.
pub(super) fn look(
    conn: &Connection,
    home: &Path,
    runner: &dyn Runner,
    desk: &str,
    now: f64,
) -> Res<Feed> {
    let roster = crate::state::Roster::load(home)?;
    let parents = FileRoster::load(home)?;
    let mut feed = Feed::default();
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
            if role != desk
                && above.as_deref() == Some(desk)
                && let Some(v) = &view
                && let Some(turn) = &v.turn
                && !limit_stopped(v)
            {
                feed.under.push(Under {
                    role: role.clone(),
                    title: title.clone(),
                    running: v.running,
                    turn: turn.clone(),
                    background: v.background,
                });
            }
            let supervisor = match &above {
                Some(a) => leases::active(conn, a)?
                    .and_then(|l| l.holder_session_id)
                    .filter(|s| *s != id),
                None => None,
            };
            feed.coordinators.push(Coordinator {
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
            feed.sessions.push(Session {
                id,
                title,
                running: false,
                idle_since: view.idle_since,
                records: records.into_iter().filter(|r| recent(r, now)).collect(),
            });
        }
    }
    Ok(feed)
}

/// A turn that a usage limit cut is not a stop to report.
fn limit_stopped(view: &SessionView) -> bool {
    view.records
        .iter()
        .flatten()
        .any(|r| matches!(r, Record::LimitStop))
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
    let looked: Vec<(String, Option<String>)> = due
        .into_iter()
        .take(PR_AT_ONCE)
        .map(|(r, _)| {
            let state = pr_state(&r);
            (r, state)
        })
        .collect();
    if looked.is_empty() {
        return Ok(());
    }
    store::update(conn, config, |engine| {
        for (reference, state) in &looked {
            engine.tried_pr(reference, now);
            if let Some(state) = state {
                engine.set_pr(reference, PrState::new(state, now));
            }
        }
        Ok(())
    })
}
