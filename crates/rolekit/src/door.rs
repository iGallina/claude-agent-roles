//! The real door classifier (DOOR-1 to DOOR-7, DOOR-10): the closed door table of `rolekit-door`,
//! the sandbox checks of the caller, and the owner-topic registry. Pure rules live in the door
//! crate; this module reads the environment (git branch, store, pools, reports, sandbox mark) and
//! refuses on a bad input.
use crate::clock;
use crate::error::{ERR, Res, fail, refuse_why};
use crate::ledger::traits::{AskSpec, DoorCheck, Verdict};
use crate::pools;
use crate::state::Roster;
use rolekit_door::{Door, DoorContext, DoorTable, Sandbox};
use rusqlite::{Connection, OptionalExtension, params};
use std::path::{Path, PathBuf};
use std::process::Command;

/// Load the single JSON door table (F-47, Q7): `<home>/door-table.json` when present,
/// else a `door_table` array/path inside `<home>/roster.json`, else the embedded default table.
pub fn load_door_table(home: Option<&Path>) -> Res<DoorTable> {
    if let Some(h) = home {
        let table_path = h.join("door-table.json");
        if table_path.exists() {
            let text = std::fs::read_to_string(&table_path)
                .or_else(|e| fail(ERR, format!("{}: {e}", table_path.display())))?;
            return DoorTable::from_json(&text)
                .or_else(|e| fail(ERR, format!("{}: {e}", table_path.display())));
        }
        let roster_path = h.join("roster.json");
        if let Ok(text) = std::fs::read_to_string(&roster_path)
            && let Ok(val) = serde_json::from_str::<serde_json::Value>(&text)
            && let Some(dt) = val.get("door_table")
        {
            if let Some(arr) = dt.as_array() {
                let raw = serde_json::to_string(arr)
                    .or_else(|e| fail(ERR, format!("roster door_table: {e}")))?;
                return DoorTable::from_json(&raw)
                    .or_else(|e| fail(ERR, format!("roster door_table: {e}")));
            }
            if let Some(rel) = dt.as_str() {
                let p = if Path::new(rel).is_absolute() {
                    PathBuf::from(rel)
                } else {
                    h.join(rel)
                };
                let raw = std::fs::read_to_string(&p)
                    .or_else(|e| fail(ERR, format!("{}: {e}", p.display())))?;
                return DoorTable::from_json(&raw)
                    .or_else(|e| fail(ERR, format!("{}: {e}", p.display())));
            }
        }
    }
    Ok(DoorTable::default_table().clone())
}

/// Classifies an ask. `cwd` is the directory whose git branch decides the `worktree` and `branch`
/// sandboxes; `None` treats every sandbox as present (the offline drills).
pub struct RealDoor {
    cwd: Option<PathBuf>,
    home: Option<PathBuf>,
    session: Option<String>,
    now_secs: Option<i64>,
    table: DoorTable,
    /// N-07: the door table on disk could not be read; `classify` reports it and exits 1.
    table_error: Option<String>,
}

fn table_or_error(home: Option<&Path>) -> (DoorTable, Option<String>) {
    match load_door_table(home) {
        Ok(t) => (t, None),
        Err(e) => (DoorTable::default_table().clone(), Some(e.msg)),
    }
}

impl RealDoor {
    /// The sandbox of the caller: its current directory, `ROLEKIT_HOME`, `ROLEKIT_SESSION`, clock.
    pub fn cwd() -> RealDoor {
        let home = std::env::var_os("ROLEKIT_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from);
        let session = std::env::var("ROLEKIT_SESSION")
            .ok()
            .filter(|s| !s.is_empty());
        let now_secs = clock::now_secs().ok();
        let (table, table_error) = table_or_error(home.as_deref());
        RealDoor {
            cwd: Some(std::env::current_dir().unwrap_or_default()),
            home,
            session,
            now_secs,
            table,
            table_error,
        }
    }

    /// Every sandbox exists (used by offline drills and `TestDoor`).
    pub fn all() -> RealDoor {
        RealDoor {
            cwd: None,
            home: None,
            session: None,
            now_secs: None,
            table: DoorTable::default_table().clone(),
            table_error: None,
        }
    }

    pub fn in_dir(dir: PathBuf) -> RealDoor {
        let home = std::env::var_os("ROLEKIT_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from);
        let session = std::env::var("ROLEKIT_SESSION")
            .ok()
            .filter(|s| !s.is_empty());
        let now_secs = clock::now_secs().ok();
        let (table, table_error) = table_or_error(home.as_deref());
        RealDoor {
            cwd: Some(dir),
            home,
            session,
            now_secs,
            table,
            table_error,
        }
    }

    pub fn for_context(
        cwd: PathBuf,
        home: Option<PathBuf>,
        session: Option<String>,
        now_secs: Option<i64>,
        table: DoorTable,
    ) -> RealDoor {
        RealDoor {
            cwd: Some(cwd),
            home,
            session,
            now_secs,
            table,
            table_error: None,
        }
    }

    pub fn table(&self) -> &DoorTable {
        &self.table
    }

    /// DOOR-3 (F-37): verify the real sandbox/condition for `effect` and `sb`.
    pub fn sandbox_met_for(&self, effect: &str, sb: Sandbox) -> bool {
        let Some(cwd) = &self.cwd else { return true };
        match effect {
            "worktree-write" | "docs-write" | "push-unprotected" | "draft-pr" => {
                is_non_protected_branch(cwd)
            }
            "sandbox-test" => self.staging_met(),
            "spawn-researcher" => self.spawn_sandbox_met("researcher", false),
            "spawn-worker" => self.spawn_sandbox_met("worker", true),
            "archive-ephemeral" => self.archive_ephemeral_met(),
            "read" | "internal-choice" | "report" | "job-pause" => self.scope_met(),
            _ => match sb {
                Sandbox::Worktree | Sandbox::Branch | Sandbox::Draft => {
                    is_non_protected_branch(cwd)
                }
                Sandbox::Staging => self.staging_met(),
                Sandbox::Scope | Sandbox::PausedSchedule => self.scope_met(),
                Sandbox::SoftDelete => self.archive_ephemeral_met(),
            },
        }
    }

    fn staging_met(&self) -> bool {
        let Some(home) = &self.home else {
            return false;
        };
        if !home.join(crate::db::SANDBOX_MARK).exists() {
            return false;
        }
        matches!(
            std::env::var(crate::runner::RUNNER_VAR).as_deref(),
            Ok("fake") | Err(_)
        )
    }

    fn scope_met(&self) -> bool {
        let (Some(home), Some(sid)) = (&self.home, &self.session) else {
            return true;
        };
        let Ok(conn) = crate::db::open(home) else {
            return false;
        };
        active_lease_role_scope(&conn, sid).is_some_and(|(_, scope)| !scope.trim().is_empty())
    }

    fn spawn_sandbox_met(&self, child_type: &str, needs_worktree: bool) -> bool {
        let Some(cwd) = &self.cwd else { return true };
        if needs_worktree && !is_non_protected_branch(cwd) {
            return false;
        }
        let (Some(home), Some(sid)) = (&self.home, &self.session) else {
            return false;
        };
        let Ok(conn) = crate::db::open(home) else {
            return false;
        };
        let Some((role_key, scope)) = active_lease_role_scope(&conn, sid) else {
            return false;
        };
        if scope.trim().is_empty() {
            return false;
        }
        let caller_type = role_key.split('+').next().unwrap_or("");
        let Ok(roster) = Roster::load(home) else {
            return false;
        };
        // F-37: the child is a roster type the caller may spawn and that the effect names (the
        // presets call the worker `task-worker`); the pool must serve that type's provider.
        let Some(caller) = roster.roles.get(caller_type) else {
            return false;
        };
        let providers: Vec<&str> = caller
            .may_spawn
            .iter()
            .filter_map(|name| roster.roles.get(name).map(|r| (name, r)))
            .filter(|(name, r)| is_child_type(child_type, name, r))
            .filter_map(|(_, r)| r.provider.as_deref())
            .collect();
        if providers.is_empty() {
            return false;
        }
        let Ok(all_pools) = pools::list_pools(&conn) else {
            return false;
        };
        let now = self
            .now_secs
            .unwrap_or_else(|| clock::now_secs().unwrap_or(0));
        all_pools.iter().any(|p| {
            providers.contains(&p.provider.as_str())
                && p.allows_scope(&scope)
                && p.has_capacity()
                && p.is_closed_at(now).ok().flatten().is_none()
        })
    }

    /// F-37 (DOOR-3): archiving is two-way only when each running ephemeral child of the caller
    /// has an accepted `DONE` report of its own generation and scope, its `done_when` command (when
    /// configured) exits `0` (LIF-8), and at least one ephemeral child exists. Standing (perennial)
    /// children never satisfy `archive-ephemeral`.
    fn archive_ephemeral_met(&self) -> bool {
        use crate::lifecycle::observe::DoneWhen;
        let (Some(home), Some(sid)) = (&self.home, &self.session) else {
            return false;
        };
        let Ok(conn) = crate::db::open(home) else {
            return false;
        };
        let Some((role_key, scope)) = active_lease_role_scope(&conn, sid) else {
            return false;
        };
        if scope.trim().is_empty() {
            return false;
        }
        let Ok(roster) = Roster::load(home) else {
            return false;
        };
        let Ok(mut st) = conn.prepare(
            "SELECT l.role_key, l.generation, l.done_when, EXISTS (
                SELECT 1 FROM messages m
                WHERE m.kind = 'report' AND m.report_state = 'DONE'
                  AND m.from_role = l.role_key AND m.generation = l.generation
                  AND m.scope = l.scope
             )
             FROM leases l
             WHERE l.state IN ('active', 'rotating')
               AND l.spawned_by_role = ?1 AND l.scope = ?2",
        ) else {
            return false;
        };
        type ChildRow = (String, i64, Option<String>, bool);
        let Ok(rows) = st.query_map(params![role_key, scope], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, bool>(3)?,
            ))
        }) else {
            return false;
        };
        let mut ephemeral_count = 0usize;
        let done_check = crate::lifecycle::observe::ShellDoneWhen::in_dir(home);
        for row in rows {
            let Ok((child_key, _gen, lease_done_when, has_done)): Result<ChildRow, _> = row else {
                return false;
            };
            let role_type = crate::ledger::addr::role_type(&child_key);
            let Some(role) = roster.roles.get(role_type) else {
                continue;
            };
            if role.kind != crate::state::Kind::Ephemeral {
                continue;
            }
            ephemeral_count += 1;
            if !has_done {
                return false;
            }
            let cmd = lease_done_when
                .filter(|c| !c.trim().is_empty())
                .or_else(|| role.done_when.clone().filter(|c| !c.trim().is_empty()));
            if let Some(cmd) = cmd
                && done_check.exit_code(&cmd).ok() != Some(0)
            {
                return false;
            }
        }
        ephemeral_count > 0
    }

    /// The door of one effect, with the caller's sandbox and an optional raise.
    fn door_of(&self, effect: &str, raise: bool) -> (String, Door) {
        let Some(row) = self.table.get(effect) else {
            let rule = if effect.is_empty() {
                "no-effector"
            } else {
                "unknown"
            };
            return (rule.into(), Door::OneWay);
        };
        let ctx = DoorContext {
            sandbox: row.sandbox.filter(|s| self.sandbox_met_for(effect, *s)),
            hint: raise.then_some(Door::OneWay),
        };
        (row.kind.clone(), self.table.door(effect, &ctx))
    }
}

/// True when the roster role `name` is the child the effect names: `worker` is the worker type
/// (`worker` or the preset-named `task-worker`), `researcher` is a researcher with a read-only
/// preset (SPEC §7.2, F-37).
fn is_child_type(effect_child: &str, name: &str, role: &crate::state::Role) -> bool {
    let preset = role.permission_preset.as_deref().map(str::trim);
    match effect_child {
        "worker" => matches!(name, "worker" | "task-worker") || preset == Some("task-worker"),
        "researcher" => {
            let preset_ok = match preset {
                Some("researcher" | "read-only") => true,
                Some(_) => false,
                None => !role.unattended && name == "researcher",
            };
            if !preset_ok {
                return false;
            }
            if let Some(allowed) = &role.allowed_two_way {
                const READ_ONLY: &[&str] = &["read", "sandbox-test", "report", "internal-choice"];
                if allowed.iter().any(|e| !READ_ONLY.contains(&e.as_str())) {
                    return false;
                }
            }
            true
        }
        other => name == other,
    }
}

fn active_lease_role_scope(conn: &Connection, sid: &str) -> Option<(String, String)> {
    conn.query_row(
        "SELECT role_key, scope FROM leases WHERE holder_session_id = ?1 AND state = 'active' LIMIT 1",
        params![sid],
        |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
    )
    .optional()
    .ok()
    .flatten()
}

/// Current git branch of `dir`, or `None` if `dir` is not inside a git worktree.
pub fn branch_of(dir: &Path) -> Option<String> {
    let out = Command::new("git")
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .current_dir(dir)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

pub fn is_non_protected_branch(dir: &Path) -> bool {
    branch_of(dir).is_some_and(|b| b != "HEAD" && !rolekit_door::is_protected_branch(&b))
}

impl DoorCheck for RealDoor {
    fn classify(&self, spec: &AskSpec) -> Res<Verdict> {
        if let Some(why) = &self.table_error {
            return fail(ERR, why.clone());
        }
        let Some(rec) = spec.options.get(spec.recommended) else {
            return refuse_why(
                "DOOR-2",
                "recommended index is outside the options",
                "rolekit ask --options <JSON_PATH>",
            );
        };
        // DOOR-7: an input that lowers a door exits 2. A model may only raise.
        for o in &spec.options {
            match o.door.as_deref() {
                None | Some("one-way") => {}
                Some("two-way") => {
                    if self.door_of(&o.effect, false).1 != Door::TwoWay {
                        return refuse_why(
                            "DOOR-7",
                            format!(
                                "option {:?} claims two-way, but code computes one-way for effect {:?}; a model may only raise a door (--raise)",
                                o.label, o.effect
                            ),
                            "rolekit ask --raise --options <JSON_PATH>",
                        );
                    }
                }
                Some(other) => {
                    return refuse_why(
                        "DOOR-1",
                        format!("option door {other:?} is not two-way or one-way"),
                        "rolekit ask --options <JSON_PATH>",
                    );
                }
            }
        }
        let raise = spec.raise || rec.door.as_deref() == Some("one-way");
        let (rule, door) = self.door_of(&rec.effect, raise);
        let table_undo = self
            .table
            .get(&rec.effect)
            .map(|r| r.undo.clone())
            .filter(|u| !u.trim().is_empty());
        // F-49 (DOOR-4): the undo of the table row is the undo that `decided` stores; the model's text
        // fills in only for a row the table does not describe.
        let undo = table_undo.or_else(|| {
            rec.undo
                .as_deref()
                .map(str::trim)
                .filter(|u| !u.is_empty())
                .map(str::to_string)
        });
        Ok(Verdict {
            door: match door {
                Door::TwoWay => "two-way",
                Door::OneWay => "one-way",
            }
            .into(),
            rule,
            undo,
        })
    }
}

/// DOOR-10: a topic outside the closed owner-topic registry exits 2.
pub fn check_topic(topic: &str) -> Res<()> {
    if rolekit_door::is_owner_topic(topic) {
        return Ok(());
    }
    refuse_why(
        "DOOR-10",
        format!(
            "topic {topic:?} is not in the owner-topic registry: {}",
            rolekit_door::OWNER_TOPICS.join(", ")
        ),
        "rolekit ask --options <JSON_PATH> --topic <OWNER_TOPIC>",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(effect: &str, door: Option<&str>, raise: bool) -> AskSpec {
        let text = serde_json::json!({"options": [{"label": "x", "effect": effect, "undo": null, "door": door}], "recommended": 0, "raise": raise});
        AskSpec::parse(&text.to_string()).expect("spec")
    }

    #[test]
    fn prose_effect_is_unknown_and_one_way() {
        let v = RealDoor::all().classify(&spec("please deploy it", None, false));
        let v = v.expect("verdict");
        assert_eq!((v.door.as_str(), v.rule.as_str()), ("one-way", "unknown"));
    }

    #[test]
    fn two_way_effect_proceeds_with_the_table_undo() {
        let v = RealDoor::all()
            .classify(&spec("worktree-write", None, false))
            .expect("verdict");
        assert_eq!(v.door, "two-way");
        assert!(v.undo.is_some_and(|u| u.contains("revert")));
    }

    #[test]
    fn a_raise_waits_and_a_lowered_door_is_refused() {
        let raised = RealDoor::all().classify(&spec("worktree-write", None, true));
        assert_eq!(raised.expect("verdict").door, "one-way");
        let err = RealDoor::all()
            .classify(&spec("deploy", Some("two-way"), false))
            .expect_err("lowered");
        assert!(err.msg.contains("DOOR-7") && err.code == 2);
    }

    #[test]
    fn a_missing_key_is_refused() {
        for bad in [
            r#"{"options":[{"label":"x"}]}"#,
            r#"{"options":[{"label":"x","effect":"read"}],"recommended":0}"#,
            r#"{"options":[{"label":"x","effect":"read","undo":null}]}"#,
            r#"{"options":[{"label":"x","effect":"read","undo":null}],"recommended":3}"#,
        ] {
            assert!(AskSpec::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_topic_outside_the_registry_is_refused() {
        assert!(check_topic("pricing").is_ok());
        assert!(check_topic("nope").is_err());
    }
}
