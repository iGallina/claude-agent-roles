//! The fake adapter: the six runner calls, labels, session id and the model-wake counter (RUN-1, RUN-2).
use rolekit::runner::{Agent, Fake, Runner};

fn l(s: &[&str]) -> Vec<String> {
    s.iter().map(|x| x.to_string()).collect()
}

mod fake {
    use super::*;

    #[test]
    fn six_calls() {
        use rolekit::runner::Obs;
        let f = Fake::in_memory();
        assert_eq!(f.wakes(), 0);
        // 1. spawn
        let a = f.spawn(&l(&["role=pm"])).unwrap();
        // 3. list
        assert_eq!(f.list(&l(&["role=pm"])).unwrap(), vec![a.clone()]);
        // 4. inspect & inspect_detail
        assert_eq!(f.inspect(&a).unwrap(), Agent::Live);
        f.labels(&a, &l(&["scope=x"])).unwrap();
        let detail = f.inspect_detail(&a).unwrap();
        assert_eq!(detail.state, Agent::Live);
        assert!(detail.turn_healthy);
        assert!(detail.labels.contains(&"scope=x".to_string()));
        assert_eq!(
            f.list(&l(&["role=pm", "scope=x"])).unwrap(),
            vec![a.clone()]
        );
        // 2. send (and send_with_id deduplication)
        f.send(&a, "hello").unwrap();
        f.send_with_id(&a, "once", "deliv-1").unwrap();
        f.send_with_id(&a, "once", "deliv-1").unwrap();
        assert_eq!(f.inbox(&a), vec!["hello", "once"]);
        // 5. archive
        f.archive(&a).unwrap();
        assert_eq!(f.inspect(&a).unwrap(), Agent::Archived);
        assert!(f.list(&l(&["role=pm"])).unwrap().is_empty());
        // 6. observe
        f.push_obs(Obs::TurnFailure { session: a.clone() }).unwrap();
        let (events, next) = f.observe(0).unwrap();
        assert_eq!(next, 1);
        assert_eq!(events, vec![Obs::TurnFailure { session: a }]);
        let (none, next2) = f.observe(next).unwrap();
        assert!(none.is_empty());
        assert_eq!(next2, 1);
        // A wake is a call that starts model work: spawn and non-duplicate send.
        assert_eq!(f.wakes(), 3);
    }

    #[test]
    fn spawn_labels_and_session() {
        let f = Fake::in_memory();
        let id = f
            .spawn(&l(&["role=worker", "spawned_by_role=pm", "scope=default"]))
            .unwrap();
        assert_eq!(
            f.list(&l(&["role=worker", "spawned_by_role=pm", "scope=default"]))
                .unwrap(),
            vec![id.clone()]
        );
        assert_eq!(
            f.session_env(&id),
            Some(("ROLEKIT_SESSION".to_string(), id.clone()))
        );
        assert_eq!(f.session_env("nope"), None);
    }

    #[test]
    fn wakes_survive_a_new_process() {
        let d = tempfile::tempdir().unwrap();
        let f = Fake::persisted(d.path()).unwrap();
        let a = f.spawn(&[]).unwrap();
        f.send(&a, "x").unwrap();
        assert_eq!(Fake::persisted(d.path()).unwrap().wakes(), 2);
    }
}
