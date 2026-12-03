//! ORG-3, ORG-4, ORG-5: approval binding, delivery in at most two hops, and the check.
use rolekit_door::{
    approval_check, approval_exit_code, deliver_approval, record_approval, Ask, DoorContext,
    DoorTable, Origin, OriginError, Payload, Sandbox,
};

fn owner_approval_text() -> Origin {
    Origin::new(
        "owner",
        "2026-12-01T12:00:00Z",
        "Aprovo o deploy do release 2.3.",
        "whatsapp:msg-12",
    )
    .expect("valid origin")
}

fn deploy_ask(payload: Payload) -> Ask {
    let table = DoorTable::default_table();
    let ctx = DoorContext {
        sandbox: Some(Sandbox::Worktree),
        hint: None,
    };
    Ask::classify(table, 7, "deploy", &ctx, payload)
}

mod origin {
    use super::*;

    #[test]
    fn approval_recorded_for_one_way_ask_bound_to_payload_and_revision() {
        let ask = deploy_ask(Payload::new("deploy 2.3", "rodar migração"));
        let approval = record_approval(&ask, &owner_approval_text(), "rev-abc123")
            .expect("one-way ask takes an approval");

        assert_eq!(approval.ask_key, "ASK-7");
        assert_eq!(approval.payload_sha256, ask.payload.sha256_hex());
        assert_eq!(approval.source_revision, "rev-abc123");
        assert_eq!(approval.origin, owner_approval_text());
    }

    #[test]
    fn approval_refused_for_two_way_ask() {
        let table = DoorTable::default_table();
        let ctx = DoorContext {
            sandbox: Some(Sandbox::SoftDelete),
            hint: None,
        };
        let ask = Ask::classify(table, 8, "spawn-researcher", &ctx, Payload::new("s", "b"));
        assert!(matches!(
            record_approval(&ask, &owner_approval_text(), "rev"),
            Err(OriginError::NotOneWay { .. })
        ));
    }

    #[test]
    fn delivery_within_two_hops_and_refused_beyond() {
        let ask = deploy_ask(Payload::new("s", "b"));
        let approval = record_approval(&ask, &owner_approval_text(), "rev").expect("approval");

        let direct = deliver_approval(&approval, &["worker+deploy"]).expect("one hop");
        assert_eq!(direct.executor, "worker+deploy");

        let two = deliver_approval(&approval, &["pm+release", "worker+deploy"]).expect("two hops");
        assert_eq!(two.executor, "worker+deploy");
        assert_eq!(two.approval, approval);

        assert_eq!(
            deliver_approval(&approval, &["cos", "pm+release", "worker+deploy"]),
            Err(OriginError::TooManyHops { hops: 3 })
        );
        assert_eq!(
            deliver_approval(&approval, &[]),
            Err(OriginError::EmptyRoute)
        );
    }

    #[test]
    fn check_passes_for_same_payload_and_fails_after_one_byte_change() {
        let payload = Payload::new("deploy 2.3", "rodar migração");
        let ask = deploy_ask(payload.clone());
        let approval = record_approval(&ask, &owner_approval_text(), "rev").expect("approval");
        let approvals = vec![approval];

        let same = approval_check(&approvals, "ASK-7", &payload);
        assert!(same.is_ok());
        assert_eq!(approval_exit_code(&same), 0);

        let changed = Payload::new(payload.summary(), &format!("{}x", payload.body()));
        let refused = approval_check(&approvals, "ASK-7", &changed);
        assert_eq!(
            refused,
            Err(OriginError::NoMatchingApproval {
                key: "ASK-7".to_string()
            })
        );
        assert_eq!(approval_exit_code(&refused), 2);
    }

    #[test]
    fn check_refuses_approval_of_another_ask_with_same_payload() {
        let payload = Payload::new("deploy 2.3", "rodar migração");
        let ask = deploy_ask(payload.clone());
        let approval = record_approval(&ask, &owner_approval_text(), "rev").expect("approval");
        assert!(approval_check(&[approval], "ASK-8", &payload).is_err());
    }

    #[test]
    fn check_without_any_approval_exits_two() {
        let payload = Payload::new("s", "b");
        assert_eq!(
            approval_exit_code(&approval_check(&[], "ASK-7", &payload)),
            2
        );
    }
}
