#![allow(dead_code)]
use rolekit::desk::admission::{DeskRoster, DeskStore};
use rolekit::desk::caps::Caps;
use rolekit::desk::fields::{AskOption, CreateRequest, Kind};

pub const T0: i64 = 1_767_225_600; // 2026-01-01T00:00:00Z

pub fn roster(creators: &[&str]) -> DeskRoster {
    DeskRoster {
        owner_role: "cos".into(),
        desk_creators: creators.iter().map(|s| s.to_string()).collect(),
        projects: ["alpha", "beta"].iter().map(|s| s.to_string()).collect(),
    }
}

pub fn store(creators: &[&str], caps: Caps) -> DeskStore {
    DeskStore::new(roster(creators), caps)
}

pub fn wide_caps() -> Caps {
    Caps {
        per_role: 1000,
        per_project: 1000,
        burst: 1000,
        burst_window_secs: 600,
        ..Caps::default()
    }
}

pub fn req(role: &str, subject: &str) -> CreateRequest {
    CreateRequest {
        caller_role: role.into(),
        scope: "area-a".into(),
        project: "alpha".into(),
        kind: Some(Kind::Decision),
        decision_kind: "choice".into(),
        subject: subject.into(),
        epoch: "e1".into(),
        source_revision: "r1".into(),
        origin_order_id: Some("ORD-1".into()),
        title: format!("decide {subject}"),
        description: "pick one".into(),
        options: vec![AskOption {
            label: "yes".into(),
            effect: "internal-choice".into(),
            undo: None,
        }],
        ..CreateRequest::default()
    }
}
