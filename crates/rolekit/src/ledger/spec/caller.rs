use super::*;
use crate::ledger::caller::{Caller, resolve};

#[test]
fn resolved_from_session_env() {
    let w = World::new();
    let (id, lease) = w.bind("worker+a", Some("pm+x"), Some("pm+x"), SCOPE);
    assert_eq!(resolve(&w.conn, None).unwrap(), Caller::Operator);
    assert_eq!(resolve(&w.conn, Some("")).unwrap(), Caller::Operator);
    assert_eq!(resolve(&w.conn, Some(&id)).unwrap(), Caller::Session(lease));
    // An unknown session is refused, not treated as the operator.
    assert_eq!(
        resolve(&w.conn, Some(&crate::runner::fake_id(99)))
            .unwrap_err()
            .code,
        2
    );
    // A retired lease is refused (LSE-3).
    leases::retire(&w.conn, "worker+a", "t").unwrap();
    assert_eq!(resolve(&w.conn, Some(&id)).unwrap_err().code, 2);
}
