//! The fake adapter: the six runner calls, labels, session id and the model-wake counter (RUN-1, RUN-2).
use rolekit::runner::{Agent, Fake, Runner};

fn l(s: &[&str]) -> Vec<String> {
    s.iter().map(|x| x.to_string()).collect()
}

mod fake {
    use super::*;

    #[test]
    fn six_calls() {
        let f = Fake::in_memory();
        assert_eq!(f.wakes(), 0);
        let a = f.spawn(&l(&["role=pm"])).unwrap();
        assert_eq!(f.list(&l(&["role=pm"])).unwrap(), vec![a.clone()]);
        assert_eq!(f.inspect(&a).unwrap(), Agent::Live);
        f.labels(&a, &l(&["scope=x"])).unwrap();
        f.send(&a, "hello").unwrap();
        assert_eq!(f.inbox(&a), vec!["hello"]);
        f.archive(&a).unwrap();
        assert_eq!(f.inspect(&a).unwrap(), Agent::Archived);
        // A wake is a call that starts model work: spawn and send. The other four read or label.
        assert_eq!(f.wakes(), 2);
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
