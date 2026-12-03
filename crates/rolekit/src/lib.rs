//! `rolekit`: role keys, an isolation guard, a clock and a runner interface with a fake adapter.
pub mod cli;
pub mod clock;
pub mod db;
pub mod drill;
pub mod error;
pub mod guard;
pub mod key;
pub mod mon_cli;
pub mod monitor;
pub mod leases;
pub mod ledger;
pub mod lifecycle;
pub mod runner;
pub mod state;
pub mod store;
