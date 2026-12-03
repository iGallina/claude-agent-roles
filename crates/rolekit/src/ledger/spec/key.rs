use super::*;
use crate::ledger::caller::Caller;
use crate::ledger::{addr, verbs};

#[test]
fn role_type_in_roster() {
    let w = World::new();
    let (_, lease) = w.bind("pm+x", None, None, SCOPE);
    let p = w.payload("x");
    let who = Caller::Session(lease);
    assert_eq!(
        verbs::delegate(&w.l(), &who, "wizard+y", &p, None)
            .unwrap_err()
            .code,
        2
    );
    assert!(verbs::delegate(&w.l(), &who, "worker+y", &p, None).is_ok());
    assert_eq!(
        verbs::send(&w.l(), &Caller::Operator, "wizard", &p, Some("s"), None)
            .unwrap_err()
            .code,
        2
    );
}

#[test]
fn grammar_refuses_uuid_upper_space_colon_slash_underscore() {
    for bad in [
        crate::runner::fake_id(98).as_str(),
        "Pm",
        "a b",
        "a:b",
        "a/b",
        "a_b",
        "a--b",
        "-a",
        "a-",
        "",
        "a+",
        &"a".repeat(33),
    ] {
        assert!(!addr::is_role_key(bad), "{bad:?}");
    }
    for ok in ["cos", "am+client-a", "pm+checkout", "worker+fix-race"] {
        assert!(addr::is_role_key(ok), "{ok:?}");
    }
    assert!(!addr::is_role_key(&format!("a+{}", "b".repeat(130))));
}
