//! Cargo test entry point for the lane accept-b acceptance tests (phases 3 and 4).
//! Cargo does not discover `tests/accept/*.rs`; `mod_b.rs` loads the four test files itself.

#[path = "accept/mod_b.rs"]
mod mod_b;
