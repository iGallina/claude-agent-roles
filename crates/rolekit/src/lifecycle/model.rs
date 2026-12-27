//! Lifecycle types and the two store traits this lane owns. The ledger lane builds the SQLite
//! tables behind them; names follow the SPEC Field names table.
use crate::error::Res;
use crate::state::Kind;

/// Exit code of a refusal by a requirement (SPEC `GEN-3`).
pub const REFUSED: i32 = 2;

/// A refusal: exit `2`, the requirement ID, and the valid command.
pub fn refuse<T>(id: &str, why: &str, valid: &str) -> Res<T> {
    crate::error::refuse_why(id, why, valid)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeaseState {
    Vacant,
    Active,
    Rotating,
    Retired,
}

/// One row of `leases`: one generation of one role key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lease {
    pub role_key: String,
    pub generation: u64,
    pub state: LeaseState,
    pub holder_session_id: String,
    pub spawned_by_role: Option<String>,
    pub reply_to_role: Option<String>,
    pub scope: String,
    pub kind: Kind,
    /// Command of an ephemeral brief; exit `0` means the work is accepted (`LIF-8`).
    pub done_when: Option<String>,
}

/// What a new bind records (`generation` and `state` come from the store).
#[derive(Debug, Clone)]
pub struct Bind {
    pub role_key: String,
    pub session: String,
    pub spawned_by_role: Option<String>,
    pub reply_to_role: Option<String>,
    pub scope: String,
    pub kind: Kind,
    pub done_when: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MsgStatus {
    Queued,
    Delivered,
    Acked,
    Closed,
}

/// The envelope fields this lane reads. `payload_path` stays a path (`STO-4`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub id: u64,
    pub kind: String,
    pub from_role: String,
    pub to_role: String,
    pub generation: u64,
    pub status: MsgStatus,
    pub payload_path: String,
    /// Scope of the row (`MSG-6`): rotation sends a row only to a lease of the same scope.
    pub scope: String,
    /// `DONE`, `BLOCKED` or `PARTIAL` for a `report` row.
    pub report_state: Option<String>,
    /// `origin.verbatim`, copied unchanged into a cold-start brief (`ORG-2`).
    pub origin: Option<String>,
}

/// Lease table. Every method is one atomic step under the store write lock (`LSE-2`).
pub trait LeaseStore {
    /// `vacant` (or no row) to `active`, `generation` + 1. Refused while an `active` or `rotating` row exists (`LSE-1`).
    fn bind(&self, b: Bind) -> Res<Lease>;
    /// The row with the highest generation for the role key.
    fn current(&self, role_key: &str) -> Option<Lease>;
    /// The newest row whose holder is this session.
    fn find_by_session(&self, session: &str) -> Option<Lease>;
    /// Every `active` lease, ordered by role key.
    fn active(&self) -> Vec<Lease>;
    /// Every row, oldest first.
    fn all(&self) -> Vec<Lease>;
    /// Compare and swap `active` to `rotating` at `generation`. A stale generation or a rotation in flight is refused (`LSE-3`, `LIF-4`).
    fn begin_rotation(&self, role_key: &str, generation: u64) -> Res<Lease>;
    /// `rotating` to `retired`, and a new `active` row at `generation` + 1 for `session`.
    fn finish_rotation(&self, role_key: &str, session: &str) -> Res<Lease>;
    /// `rotating` back to `active` when the new session could not start.
    fn abort_rotation(&self, role_key: &str);
    /// Every lease that has stayed `rotating` past the store's grace time: a crash between
    /// `spawn` and `finish_rotation` leaves one (`LIF-4`). A rotation in flight is not stale.
    fn stale_rotating(&self) -> Vec<Lease>;
    /// The first store error since the last call, if a read above returned an empty answer
    /// because the store failed. A caller that acts on an empty answer checks this first.
    fn take_error(&self) -> Res<()> {
        Ok(())
    }
    /// Claim the hold alarm of a recorded error stretch. `None` means no stretch was recorded.
    fn claim_held_alarm(&self, _role_key: &str, _generation: u64) -> Res<Option<bool>> {
        Ok(None)
    }
    /// Compare and swap `active` to `vacant`. `true` only for the caller that changed the row.
    fn set_vacant(&self, role_key: &str, generation: u64) -> bool;
    /// Compare and swap `active` to `retired` (the `archive` transition).
    fn retire(&self, role_key: &str, generation: u64) -> Res<Lease>;
}

/// See [`MessageStore::hold_rows`].
pub trait RowHold {}
impl RowHold for () {}

/// Message table: only the steps lifecycle needs.
pub trait MessageStore {
    fn enqueue(&self, m: Message) -> Message;
    fn get(&self, id: u64) -> Option<Message>;
    /// Rows for the role key that are `queued` or `delivered`: the ones a new holder must receive.
    /// The row is left to the digest job of its role: rotation does not send it.
    fn of_the_digest(&self, _m: &Message) -> bool {
        false
    }
    fn open_for(&self, to_role: &str) -> Vec<Message>;
    /// `delivered`, with a delivery record for the lease that now holds the role (`MSG-1`).
    fn mark_delivered(&self, m: &Message, to: &Lease);
    /// Keeps `deliver` off `role_key` while the caller sends `ids` to the holder of `generation`,
    /// until the returned value is dropped. A store with no `deliver` beside it holds nothing.
    fn hold_rows(
        &self,
        role_key: &str,
        generation: u64,
        ids: &[u64],
    ) -> Res<Box<dyn RowHold + '_>> {
        let _ = (role_key, generation, ids);
        Ok(Box::new(()))
    }
    fn ack(&self, id: u64);
    /// A `DONE` report row from the role key at this generation exists (`LIF-8`).
    fn has_report_from(&self, from_role: &str, generation: u64) -> bool;
}
