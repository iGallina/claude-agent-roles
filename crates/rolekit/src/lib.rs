//! `rolekit`: role keys, an isolation guard, a clock and a runner interface with a fake adapter.
pub mod adapters;
pub mod check;
pub mod cli;
pub mod clock;
pub mod db;
pub mod desk;
pub mod doctor;
pub mod drill;
pub mod error;
pub mod guard;
pub mod key;
pub mod leases;
pub mod ledger;
pub mod lifecycle;
pub mod mon_cli;
pub mod monitor;
pub mod pools;
pub mod presets;
pub mod runner;
pub mod spawn;
pub mod state;
pub mod store;
pub mod wiring;
pub mod wiring_lifecycle;

#[path = "desk/executor.rs"]
pub mod desk_executor;
