//! The real door classifier (DOOR-1 to DOOR-7, DOOR-10): the closed door table of `rolekit-door`,
//! the sandbox checks of the caller, and the owner-topic registry. Pure rules live in the door
//! crate; this module reads the environment (git branch, runner) and refuses on a bad input.
use crate::error::Res;
use crate::ledger::refuse;
use crate::ledger::traits::{AskSpec, DoorCheck, Verdict};
use rolekit_door::{Door, DoorContext, DoorTable, Sandbox};
use std::path::PathBuf;
use std::process::Command;

/// Classifies an ask. `cwd` is the directory whose git branch decides the `worktree` and `branch`
/// sandboxes; `None` treats every sandbox as present (the offline drills).
pub struct RealDoor {
    cwd: Option<PathBuf>,
}

impl RealDoor {
    /// The sandbox of the caller: its current directory.
    pub fn cwd() -> RealDoor {
        RealDoor {
            cwd: Some(std::env::current_dir().unwrap_or_default()),
        }
    }

    /// Every sandbox exists.
    pub fn all() -> RealDoor {
        RealDoor { cwd: None }
    }

    pub fn in_dir(dir: PathBuf) -> RealDoor {
        RealDoor { cwd: Some(dir) }
    }

    /// DOOR-3: does the sandbox that a two-way row names exist? A session that is not in a git
    /// worktree on a non-protected branch has no `worktree` or `branch` sandbox.
    fn sandbox_met(&self, sb: Sandbox) -> bool {
        let Some(cwd) = &self.cwd else { return true };
        match sb {
            Sandbox::Scope | Sandbox::Draft | Sandbox::SoftDelete | Sandbox::PausedSchedule => true,
            Sandbox::Staging => std::env::var("ROLEKIT_RUNNER").is_ok_and(|v| v == "fake"),
            Sandbox::Worktree | Sandbox::Branch => branch_of(cwd)
                .is_some_and(|b| b != "HEAD" && !rolekit_door::is_protected_branch(&b)),
        }
    }

    /// The door of one effect, with the caller's sandbox and an optional raise.
    fn door_of(&self, effect: &str, raise: bool) -> (String, Door) {
        let table = DoorTable::default_table();
        let Some(row) = table.get(effect) else {
            let rule = if effect.is_empty() {
                "no-effector"
            } else {
                "unknown"
            };
            return (rule.into(), Door::OneWay);
        };
        let ctx = DoorContext {
            sandbox: row.sandbox.filter(|s| self.sandbox_met(*s)),
            hint: raise.then_some(Door::OneWay),
        };
        (row.kind.clone(), table.door(effect, &ctx))
    }
}

fn branch_of(dir: &std::path::Path) -> Option<String> {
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

impl DoorCheck for RealDoor {
    fn classify(&self, spec: &AskSpec) -> Res<Verdict> {
        let Some(rec) = spec.options.get(spec.recommended) else {
            return Err(refuse("DOOR-2", "recommended index is outside the options"));
        };
        // DOOR-7: an input that lowers a door exits 2. A model may only raise.
        for o in &spec.options {
            match o.door.as_deref() {
                None | Some("one-way") => {}
                Some("two-way") => {
                    if self.door_of(&o.effect, false).1 != Door::TwoWay {
                        return Err(refuse(
                            "DOOR-7",
                            format!(
                                "option {:?} claims two-way, but code computes one-way for effect {:?}; a model may only raise a door (--raise)",
                                o.label, o.effect
                            ),
                        ));
                    }
                }
                Some(other) => {
                    return Err(refuse(
                        "DOOR-1",
                        format!("option door {other:?} is not two-way or one-way"),
                    ));
                }
            }
        }
        let raise = spec.raise || rec.door.as_deref() == Some("one-way");
        let (rule, door) = self.door_of(&rec.effect, raise);
        let table_undo = DoorTable::default_table()
            .get(&rec.effect)
            .map(|r| r.undo.clone())
            .filter(|u| !u.is_empty());
        Ok(Verdict {
            door: match door {
                Door::TwoWay => "two-way",
                Door::OneWay => "one-way",
            }
            .into(),
            rule,
            undo: rec.undo.clone().or(table_undo),
        })
    }
}

/// DOOR-10: a topic outside the closed owner-topic registry exits 2.
pub fn check_topic(topic: &str) -> Res<()> {
    if rolekit_door::is_owner_topic(topic) {
        return Ok(());
    }
    Err(refuse(
        "DOOR-10",
        format!(
            "topic {topic:?} is not in the owner-topic registry: {}",
            rolekit_door::OWNER_TOPICS.join(", ")
        ),
    ))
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
