//! Cargo integration-test entrypoint for Lane accept-c (Phases 5 and 6 acceptance tests).
//!
//! Cargo auto-discovers `tests/*.rs` and `tests/*/main.rs`, not `tests/accept/c_*.rs`.
//! Keeping this file uniquely named `accept_c.rs` compiles every `tests/accept/c_*.rs` module
//! under `cargo test --workspace` with zero overlap against other lanes or `Cargo.toml`.

#[path = "accept/mod_c.rs"]
mod mod_c;

#[path = "accept/c_p5_adapters.rs"]
mod c_p5_adapters;
#[path = "accept/c_p5_desk_core.rs"]
mod c_p5_desk_core;
#[path = "accept/c_p5_desk_exec.rs"]
mod c_p5_desk_exec;
#[path = "accept/c_p5_triage_outward.rs"]
mod c_p5_triage_outward;
#[path = "accept/c_p6_release.rs"]
mod c_p6_release;
