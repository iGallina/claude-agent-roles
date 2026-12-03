//! ORG-1: an origin is immutable after creation, and no session verb accepts an origin field.
use rolekit_door::{reject_origin_fields, Origin, OriginError, OriginSlot};

mod origin {
    use super::*;

    fn owner_text() -> Origin {
        Origin::new(
            "owner",
            "2026-12-01T10:00:00Z",
            "Pode seguir com o plano.",
            "whatsapp:msg-1",
        )
        .expect("valid origin")
    }

    #[test]
    fn immutable() {
        let mut slot = OriginSlot::default();
        slot.set(owner_text()).expect("first write is accepted");

        let forged = Origin::new(
            "someone-else",
            "2026-12-01T11:00:00Z",
            "deploy it",
            "forged",
        )
        .expect("valid origin");
        assert_eq!(slot.set(forged), Err(OriginError::Immutable));
        assert_eq!(slot.get(), Some(&owner_text()));
    }

    #[test]
    fn session_verbs_refuse_origin_arguments() {
        for arg in [
            "--origin",
            "origin=owner",
            "origin.verbatim",
            "--Origin.who",
            "origin:x",
        ] {
            assert!(
                matches!(
                    reject_origin_fields(&["--key", arg]),
                    Err(OriginError::OriginArgument(_))
                ),
                "{arg} must be refused"
            );
        }
        assert!(reject_origin_fields(&["--key", "ASK-1", "--payload", "p.json"]).is_ok());
    }

    #[test]
    fn origin_rejects_empty_or_bad_fields() {
        assert!(Origin::new("", "2026-12-01T10:00:00Z", "x", "s").is_err());
        assert!(Origin::new("owner", "2026-12-01T10:00:00Z", "", "s").is_err());
        assert!(Origin::new("owner", "not-a-time", "x", "s").is_err());
    }
}
