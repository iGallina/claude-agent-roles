//! Origin of the owner's words, origin copy, approval binding and the approval check.
//! SPEC Section 6: ORG-1 to ORG-6. Pure functions only: no I/O, no clock, no store.

use crate::{time, Door, DoorContext, DoorTable};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::fmt;

/// Immutable record of what the principal wrote. Fields are private and there is no setter,
/// so the only way to change an origin is to create another one (ORG-1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Origin {
    who: String,
    at: String,
    verbatim: String,
    source: String,
}

impl Origin {
    /// `at` must be an RFC 3339 UTC timestamp. `who`, `verbatim` and `source` must be non-empty.
    pub fn new(who: &str, at: &str, verbatim: &str, source: &str) -> Result<Self, OriginError> {
        if who.trim().is_empty() || verbatim.is_empty() || source.trim().is_empty() {
            return Err(OriginError::InvalidOrigin(
                "who, verbatim and source must be non-empty".to_string(),
            ));
        }
        // Reuse the door crate's UTC parser as the validator; the value itself is kept as given.
        time::add_24h_utc(at).map_err(|_| OriginError::InvalidOrigin(format!("at: {at}")))?;
        Ok(Self {
            who: who.to_string(),
            at: at.to_string(),
            verbatim: verbatim.to_string(),
            source: source.to_string(),
        })
    }

    pub fn who(&self) -> &str {
        &self.who
    }

    pub fn at(&self) -> &str {
        &self.at
    }

    pub fn verbatim(&self) -> &str {
        &self.verbatim
    }

    pub fn source(&self) -> &str {
        &self.source
    }
}

/// A slot that may be filled once. Any later write is refused (ORG-1).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OriginSlot {
    origin: Option<Origin>,
}

impl OriginSlot {
    pub fn set(&mut self, origin: Origin) -> Result<(), OriginError> {
        if self.origin.is_some() {
            return Err(OriginError::Immutable);
        }
        self.origin = Some(origin);
        Ok(())
    }

    pub fn get(&self) -> Option<&Origin> {
        self.origin.as_ref()
    }
}

/// Refuse any session-verb argument that names an origin field (ORG-1).
/// `args` are the argument names as typed, e.g. `--origin`, `origin.who`, `origin=`.
pub fn reject_origin_fields(args: &[&str]) -> Result<(), OriginError> {
    for arg in args {
        let name = arg
            .trim_start_matches('-')
            .split(['=', ':', '.'])
            .next()
            .unwrap_or("");
        if name.eq_ignore_ascii_case("origin") {
            return Err(OriginError::OriginArgument((*arg).to_string()));
        }
    }
    Ok(())
}

/// The owner-facing text a model may write beside the origin. It never changes `Origin` (ORG-6).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Payload {
    summary: String,
    body: String,
}

impl Payload {
    pub fn new(summary: &str, body: &str) -> Self {
        Self {
            summary: summary.to_string(),
            body: body.to_string(),
        }
    }

    pub fn summary(&self) -> &str {
        &self.summary
    }

    pub fn body(&self) -> &str {
        &self.body
    }

    /// Lowercase hex SHA-256 over the canonical JSON pair `[summary, body]`, so a one-byte
    /// change anywhere in the payload changes the hash and boundaries cannot be shifted.
    pub fn sha256_hex(&self) -> String {
        let canonical = serde_json::to_vec(self).expect("payload always serializes");
        Sha256::digest(&canonical)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }
}

/// A row that carries an origin copy (ORG-2) next to its payload, never inside it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub origin: Origin,
    pub payload: Payload,
}

/// A child brief. The origin is copied from the parent (ORG-2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Brief {
    pub origin: Origin,
    pub body: String,
}

/// Spawn a child: the child brief carries the parent origin unchanged.
pub fn spawn_brief(parent: &Origin, body: &str) -> Brief {
    Brief {
        origin: parent.clone(),
        body: body.to_string(),
    }
}

/// Delegate: the new row carries the parent origin unchanged (ORG-2).
pub fn delegate_row(parent: &Origin, payload: Payload) -> Row {
    Row {
        origin: parent.clone(),
        payload,
    }
}

/// An `ask` that the door classifier has already decided (DOOR-2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ask {
    pub id: u64,
    pub effect: String,
    pub door: Door,
    pub payload: Payload,
}

impl Ask {
    /// Compute `door` from the effector and the closed table; the caller cannot pass a door.
    pub fn classify(
        table: &DoorTable,
        id: u64,
        effect: &str,
        ctx: &DoorContext,
        payload: Payload,
    ) -> Self {
        Self {
            id,
            effect: effect.to_string(),
            door: table.door(effect, ctx),
            payload,
        }
    }

    pub fn key(&self) -> String {
        format!("ASK-{}", self.id)
    }
}

/// An owner approval of a `one-way` ask: an origin bound to the payload hash and source revision (ORG-3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Approval {
    pub ask_key: String,
    pub payload_sha256: String,
    pub source_revision: String,
    pub origin: Origin,
}

/// Store the owner approval of a one-way ask (ORG-3). Two-way asks need no approval and are refused.
pub fn record_approval(
    ask: &Ask,
    owner_origin: &Origin,
    source_revision: &str,
) -> Result<Approval, OriginError> {
    if ask.door != Door::OneWay {
        return Err(OriginError::NotOneWay {
            effect: ask.effect.clone(),
        });
    }
    if source_revision.trim().is_empty() {
        return Err(OriginError::InvalidOrigin(
            "source revision is empty".to_string(),
        ));
    }
    Ok(Approval {
        ask_key: ask.key(),
        payload_sha256: ask.payload.sha256_hex(),
        source_revision: source_revision.to_string(),
        origin: owner_origin.clone(),
    })
}

/// Maximum number of hops from the owner to the executing session (ORG-4).
pub const MAX_APPROVAL_HOPS: usize = 2;

/// The approval reached the executing session. `route` is the list of roles after the owner,
/// ending at the executor. It is at most `MAX_APPROVAL_HOPS` long.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Delivery {
    pub executor: String,
    pub approval: Approval,
}

pub fn deliver_approval(approval: &Approval, route: &[&str]) -> Result<Delivery, OriginError> {
    let Some(executor) = route.last() else {
        return Err(OriginError::EmptyRoute);
    };
    if route.len() > MAX_APPROVAL_HOPS {
        return Err(OriginError::TooManyHops { hops: route.len() });
    }
    Ok(Delivery {
        executor: (*executor).to_string(),
        approval: approval.clone(),
    })
}

/// `rolekit approval check --key <ASK-id>`: exit 0 only when an approval for the same ask key
/// has the same payload hash (ORG-5). Any change to the payload makes this fail.
pub fn approval_check(
    approvals: &[Approval],
    key: &str,
    payload: &Payload,
) -> Result<(), OriginError> {
    let hash = payload.sha256_hex();
    if approvals
        .iter()
        .any(|a| a.ask_key == key && a.payload_sha256 == hash)
    {
        Ok(())
    } else {
        Err(OriginError::NoMatchingApproval {
            key: key.to_string(),
        })
    }
}

/// CLI exit code for a check result: `0` accepted, `2` refused by a requirement.
pub fn approval_exit_code(result: &Result<(), OriginError>) -> i32 {
    match result {
        Ok(()) => 0,
        Err(_) => 2,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OriginError {
    /// ORG-1: an origin cannot change after creation.
    Immutable,
    /// ORG-1: a session verb tried to pass an origin field.
    OriginArgument(String),
    InvalidOrigin(String),
    /// ORG-3: only one-way asks take an approval.
    NotOneWay {
        effect: String,
    },
    /// ORG-4: the route is empty.
    EmptyRoute,
    /// ORG-4: more than two hops from the owner.
    TooManyHops {
        hops: usize,
    },
    /// ORG-5: no approval with this key and payload hash.
    NoMatchingApproval {
        key: String,
    },
}

impl fmt::Display for OriginError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            OriginError::Immutable => write!(f, "origin is immutable after creation (ORG-1)"),
            OriginError::OriginArgument(arg) => {
                write!(f, "session verbs take no origin field: {arg} (ORG-1)")
            }
            OriginError::InvalidOrigin(msg) => write!(f, "invalid origin: {msg}"),
            OriginError::NotOneWay { effect } => {
                write!(
                    f,
                    "approval is only recorded for one-way asks, effect: {effect} (ORG-3)"
                )
            }
            OriginError::EmptyRoute => write!(f, "approval route is empty (ORG-4)"),
            OriginError::TooManyHops { hops } => write!(
                f,
                "approval needs {hops} hops, the limit is {MAX_APPROVAL_HOPS} (ORG-4)"
            ),
            OriginError::NoMatchingApproval { key } => {
                write!(
                    f,
                    "no approval origin for {key} with this payload hash (ORG-5)"
                )
            }
        }
    }
}

impl std::error::Error for OriginError {}
