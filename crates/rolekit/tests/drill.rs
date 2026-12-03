//! The exit-test drill of Phase 1, run on a sandbox home with the fake adapter.
mod common;
use common::*;

#[test]
fn drill_blind_reader_passes() {
    let b = Box_::sandbox();
    let r = b.run(&["drill", "blind-reader"]);
    assert_eq!(r.code, 0, "{}{}", r.out, r.err);
    assert!(r.out.contains("drill blind-reader: PASS"), "{}", r.out);
    // A second run on the same home passes too.
    assert_eq!(b.run(&["drill", "blind-reader"]).code, 0);
}
