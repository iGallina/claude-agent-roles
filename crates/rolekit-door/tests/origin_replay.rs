//! Plan replay of the audited cases, expressed on the pure functions (not the CLI):
//! two-way proceeds with no owner touch, a deploy waits, and one approval reaches the worker.
use rolekit_door::{
    approval_check, approval_exit_code, build_decided, deliver_approval, record_approval, Ask,
    DoorContext, DoorTable, Origin, Outcome, Payload, Sandbox,
};

fn owner_text(verbatim: &str) -> Origin {
    Origin::new("owner", "2026-12-01T09:00:00Z", verbatim, "whatsapp:msg-30").expect("valid origin")
}

mod origin {
    use super::*;

    #[test]
    fn two_way_case_proceeds_with_no_owner_touch() {
        let table = DoorTable::default_table();
        let ctx = DoorContext {
            sandbox: Some(Sandbox::SoftDelete),
            hint: None,
        };
        let ask = Ask::classify(
            table,
            1,
            "spawn-researcher",
            &ctx,
            Payload::new("pesquisa", "b"),
        );

        assert_eq!(ask.door.outcome(), Outcome::Proceed);

        // The decided record is written by code, with a 24-hour override window.
        let decided = build_decided("spawn-researcher", &ctx, "2026-12-01T09:00:00Z")
            .expect("two-way row builds a decided record");
        assert_eq!(decided.override_until, "2026-12-02T09:00:00Z");
        assert!(!decided.undo.trim().is_empty());
    }

    #[test]
    fn deploy_case_waits_and_one_approval_reaches_worker() {
        let table = DoorTable::default_table();
        let ctx = DoorContext {
            sandbox: Some(Sandbox::Worktree),
            hint: None,
        };
        let payload = Payload::new("deploy release 2.3", "migração e publicação");
        let ask = Ask::classify(table, 2, "deploy", &ctx, payload.clone());

        assert_eq!(ask.door.outcome(), Outcome::Wait);
        assert_eq!(ask.key(), "ASK-2");
        assert!(build_decided("deploy", &ctx, "2026-12-01T09:00:00Z").is_err());

        // Before the approval the worker cannot proceed.
        assert_eq!(
            approval_exit_code(&approval_check(&[], "ASK-2", &payload)),
            2
        );

        // One owner approval, bound to the payload hash and the source revision.
        let approval = record_approval(&ask, &owner_text("Aprovo o deploy."), "rev-9f2e")
            .expect("approval of one-way ask");
        let delivery = deliver_approval(&approval, &["pm+release", "worker+deploy"])
            .expect("reaches the worker in two hops");
        assert_eq!(delivery.executor, "worker+deploy");

        let approvals = vec![delivery.approval];
        assert_eq!(
            approval_exit_code(&approval_check(&approvals, "ASK-2", &payload)),
            0
        );

        // One byte of the payload changes: the approval no longer matches.
        let edited = Payload::new("deploy release 2.3", "migração e publicação!");
        assert_eq!(
            approval_exit_code(&approval_check(&approvals, "ASK-2", &edited)),
            2
        );
    }
}
