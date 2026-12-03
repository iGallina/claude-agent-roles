//! Phase 3: lifecycle and cold rotation (`LIF-1` to `LIF-8`, the stale-generation refusal of `LSE-3`).
//! `LeaseStore` and `MessageStore` are this module's own traits with in-memory fakes; the ledger
//! lane builds the SQLite tables behind the same shapes.
pub mod archive;
pub mod authority;
pub mod drill;
pub mod mem;
pub mod model;
pub mod observe;
pub mod rotate;
pub mod tick;

pub use model::*;

#[cfg(test)]
include!("tests.rs");
