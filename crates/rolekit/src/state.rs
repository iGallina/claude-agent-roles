//! Assignment state (`assignments.json`) and the roster that says which keys are valid.
use crate::error::{DRIFT, Res, fail};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Perennial,
    Ephemeral,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Entry {
    pub id: String,
    pub name: String,
    pub desc: String,
    pub set_at: String,
    pub kind: Kind,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Retired {
    pub key: String,
    #[serde(flatten)]
    pub entry: Entry,
    pub retired_at: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct State {
    #[serde(default)]
    pub entries: BTreeMap<String, Entry>,
    #[serde(default)]
    pub history: Vec<Retired>,
}

impl State {
    /// Moves an entry to history. Returns whether the key existed.
    pub fn retire(&mut self, key: &str, at: &str) -> bool {
        match self.entries.remove(key) {
            Some(entry) => {
                self.history.push(Retired {
                    key: key.into(),
                    entry,
                    retired_at: at.into(),
                });
                true
            }
            None => false,
        }
    }

    pub fn key_of(&self, id: &str) -> Option<&str> {
        self.entries
            .iter()
            .find(|(_, e)| e.id == id)
            .map(|(k, _)| k.as_str())
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Role {
    pub kind: Kind,
    /// Account managers and project managers carry an area: a key without one would match every area.
    /// `true`: the key needs `+<area>`; `false`: the key refuses it; absent: either (SPEC key grammar).
    #[serde(default)]
    pub area_required: Option<bool>,
    /// The role type that receives escalations from this one (SPEC roster).
    #[serde(default)]
    pub parent: Option<String>,
    /// The role types this one may spawn (SPEC `may_spawn` edges).
    #[serde(default)]
    pub may_spawn: Vec<String>,
    /// Context budget of a holder; `tick` rotates a holder above it (SPEC `LIF-8`).
    #[serde(default)]
    pub context_budget: Option<u64>,
    /// Command of an ephemeral role; exit `0` accepts its report (SPEC `LIF-8`).
    #[serde(default)]
    pub done_when: Option<String>,
    /// Spawn fields (SPEC roster; `spawn` reads them): provider, pool, scope, options, preset.
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub pool: Option<String>,
    #[serde(default)]
    pub scope: Option<String>,
    #[serde(default)]
    pub options: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    pub unattended: bool,
    #[serde(default)]
    pub permission_preset: Option<String>,
    #[serde(default)]
    pub allowed_two_way: Option<Vec<String>>,
    #[serde(default)]
    pub max_depth: Option<usize>,
}

/// One provider of the provider-model map: the options its sessions accept.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderEntry {
    #[serde(default)]
    pub options: Vec<String>,
    /// The models the provider lists: a name list, or a map of name to the options that model accepts.
    #[serde(default)]
    pub models: ModelList,
}

/// `models` of a provider entry: names only, or names with their own options.
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum ModelList {
    Names(Vec<String>),
    Map(BTreeMap<String, Vec<String>>),
}

impl Default for ModelList {
    fn default() -> Self {
        ModelList::Names(Vec::new())
    }
}

impl ModelList {
    pub fn into_map(&self) -> BTreeMap<String, Vec<String>> {
        match self {
            ModelList::Names(v) => v.iter().map(|n| (n.clone(), Vec::new())).collect(),
            ModelList::Map(m) => m.clone(),
        }
    }
}

/// Caps of the `desk` section of `roster.json` (DSK caps); an absent field keeps the code default.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct DeskCapsSection {
    pub per_role: Option<usize>,
    pub per_project: Option<usize>,
    pub burst: Option<usize>,
    pub burst_window_secs: Option<i64>,
    pub owner_throughput_per_day: Option<f64>,
    pub owner_share: Option<f64>,
}

/// The optional `desk` section of `roster.json` (DSK-1, DSK-8): the owner-facing role, the role types
/// that may create desk items, the closed project set and the caps. The desk lane reads it from here.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct DeskSection {
    pub owner_role: Option<String>,
    pub creators: Option<Vec<String>>,
    pub projects: Option<Vec<String>>,
    #[serde(default)]
    pub caps: Option<DeskCapsSection>,
    /// Fields a later desk lane adds; the roster loads them without refusing.
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Roster {
    pub roles: BTreeMap<String, Role>,
    /// The desk section (F-91): present in the file or `None`.
    #[serde(default)]
    pub desk: Option<DeskSection>,
    /// SPEC `provider_model_map`: provider name to the options it lists (SPN-3).
    #[serde(default)]
    pub provider_model_map: BTreeMap<String, ProviderEntry>,
    /// A door table kept inside the roster (F-47): `door.rs` reads it; the roster only admits the key (N-07).
    #[serde(default)]
    pub door_table: Option<serde_json::Value>,
    /// Exact Paseo version to allow without a conformance fixture, for example `"0.22.9"`.
    #[serde(default)]
    pub allow_untested_paseo_version: Option<String>,
}

/// The built-in preset: an owner-facing role, a worker and a researcher.
const SOLO: &str = include_str!("../../../presets/solo.json");

impl Roster {
    /// `<home>/roster.json` when it exists, else the built-in `solo` preset.
    pub fn load(home: &Path) -> Res<Roster> {
        let p = home.join("roster.json");
        let (text, from) = match std::fs::read_to_string(&p) {
            Ok(t) => (t, p.display().to_string()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                (SOLO.to_string(), "presets/solo.json".into())
            }
            Err(e) => {
                return fail(
                    DRIFT,
                    format!("roster.json unreadable at {}: {e}", p.display()),
                );
            }
        };
        let roster: Roster = serde_json::from_str(&text)
            .or_else(|e| fail(DRIFT, format!("roster invalid ({from}): {e}")))?;
        roster.check_desk_creators(&from)?;
        Ok(roster)
    }

    /// A10 (D6): an ephemeral role type never creates desk items; only the owner-facing chain
    /// speaks to the owner. Every reader of the roster refuses it, not only the desk loader.
    fn check_desk_creators(&self, from: &str) -> Res<()> {
        let creators = self.desk.iter().filter_map(|d| d.creators.as_ref());
        for name in creators.flatten() {
            if self
                .roles
                .get(name)
                .is_some_and(|r| r.kind == Kind::Ephemeral)
            {
                return fail(
                    DRIFT,
                    format!(
                        "roster invalid ({from}): desk.creators names `{name}`, an ephemeral role; valid: perennial roles only"
                    ),
                );
            }
        }
        Ok(())
    }
}
