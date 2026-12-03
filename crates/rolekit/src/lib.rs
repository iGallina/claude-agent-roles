//! `rolekit`: role keys, an isolation guard, a clock and a runner interface with a fake adapter.
pub mod cli;
pub mod clock;
pub mod error;
pub mod guard;
pub mod key;
pub mod runner;
pub mod state;
pub mod store;

#[path = "desk/executor.rs"]
pub mod desk_executor;
