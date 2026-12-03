mod desk_support;
use desk_support::*;

mod desk {
    use super::*;
    use rolekit::desk::admission::DeskStore;
    use rolekit::desk::caps::Caps;
    use rolekit::desk::counters::Counters;
    use rolekit::desk::expiry;
    use rolekit::desk::fields::{AskOption, Evidence};
    use rolekit::desk::filter::{self, Registry};
    use std::sync::{Arc, Mutex};

    #[test]
    fn concurrent_creates_one_item() {
        let roles: Vec<String> = (0..8).map(|n| format!("r{n}")).collect();
        let names: Vec<&str> = roles.iter().map(String::as_str).collect();
        let s = Arc::new(Mutex::new(store(&names, wide_caps())));
        let hs: Vec<_> = roles
            .iter()
            .map(|r| {
                let (s, r) = (Arc::clone(&s), r.clone());
                std::thread::spawn(move || {
                    s.lock()
                        .unwrap()
                        .create(&req(&r, "same-subject"), T0)
                        .unwrap()
                })
            })
            .collect();
        let out: Vec<_> = hs.into_iter().map(|h| h.join().unwrap()).collect();
        let s = s.lock().unwrap();
        assert_eq!(s.items.len(), 1);
        assert_eq!(s.items[0].waiters.len(), 8, "each waiter kept");
        assert_eq!(out.iter().filter(|c| !c.attached).count(), 1);
    }

    #[test]
    fn no_merge_on_title() {
        let mut s = store(&["w"], wide_caps());
        let mut a = req("w", "subject-one");
        let mut b = req("w", "subject-two");
        a.title = "Same title".into();
        b.title = "Same title".into();
        s.create(&a, T0).unwrap();
        let c = s.create(&b, T0).unwrap();
        assert!(!c.attached);
        assert_eq!(s.items.len(), 2);
    }

    #[test]
    fn unknown_project_refused() {
        let mut s = store(&["w"], wide_caps());
        let mut r = req("w", "x");
        r.project = "nope".into();
        let e = s.create(&r, T0).unwrap_err();
        assert_eq!((e.req, rolekit::desk::fields::Refusal::EXIT), ("DSK-8", 2));
        assert_eq!(s.count_events("refused"), 1);
    }

    #[test]
    fn ceiling_from_roster_numbers() {
        assert_eq!(Caps::default().inflow_ceiling(), 10); // 3 per day / 0.30
        let c = Caps {
            owner_throughput_per_day: 6.0,
            owner_share: 0.5,
            ..Caps::default()
        };
        assert_eq!(c.inflow_ceiling(), 12);
    }

    #[test]
    fn code_fields_refused_from_caller() {
        let mut s = store(&["w"], wide_caps());
        for f in ["priority", "key", "dedupe_key", "filter_evidence", "state"] {
            let mut r = req("w", "x");
            r.supplied_code_fields = vec![f.into()];
            assert_eq!(s.create(&r, T0).unwrap_err().req, "DSK-34", "{f}");
        }
        assert!(s.items.is_empty());
    }

    fn one(s: &mut DeskStore) -> String {
        s.create(&req("w", "x"), T0).unwrap().key
    }

    #[test]
    fn hands_registry() {
        let mut s = store(&["w"], wide_caps());
        let reg = Registry::default();
        let k = one(&mut s);
        s.set_evidence(&k, Evidence::Hands, "make coffee");
        assert_eq!(s.send_to_owner(&k, &reg, T0).unwrap_err().req, "DSK-12");
        s.set_evidence(&k, Evidence::Hands, "hardware token");
        s.send_to_owner(&k, &reg, T0).unwrap();
        assert_eq!(s.owner_items(&reg).len(), 1);
    }

    #[test]
    fn owner_only_registry() {
        let mut s = store(&["w"], wide_caps());
        let mut reg = Registry::default();
        let k = one(&mut s);
        s.set_evidence(&k, Evidence::OwnerOnly, "no-such-row");
        assert_eq!(s.send_to_owner(&k, &reg, T0).unwrap_err().req, "DSK-13");
        s.set_evidence(&k, Evidence::OwnerOnly, "owner-fact");
        assert_eq!(
            s.send_to_owner(&k, &reg, T0).unwrap_err().req,
            "DSK-13",
            "owner-fact needs a lookup record"
        );
        reg.lookups.insert(k.clone());
        s.send_to_owner(&k, &reg, T0).unwrap();
        s.set_evidence(&k, Evidence::OwnerOnly, "billing-policy");
        reg.owner_topics.insert("billing-policy".into());
        assert!(filter::check(s.get(&k).unwrap(), &reg).is_ok());
    }

    #[test]
    fn no_evidence_never_reaches_owner() {
        let mut s = store(&["w"], wide_caps());
        let reg = Registry::default();
        let k = one(&mut s);
        assert_eq!(s.send_to_owner(&k, &reg, T0).unwrap_err().req, "DSK-11");
        assert!(s.owner_items(&reg).is_empty());
    }

    #[test]
    fn defects_and_misses_counted() {
        let mut s = store(&["w"], wide_caps());
        let reg = Registry::default();
        let (a, b) = (
            s.create(&req("w", "a"), T0).unwrap().key,
            s.create(&req("w", "b"), T0).unwrap().key,
        );
        s.force_reach(&a, T0);
        s.close(&b, false, "auto", T0 + 5);
        s.owner_override(&b, T0 + 9);
        let c = Counters::compute(&s, &reg, T0 + 10);
        assert_eq!((c.defects, c.misses, c.reached_owner_7d), (1, 1, 1));
        assert!(c.lines().contains("defects 1\nmisses 1\n"));
    }

    #[test]
    fn closed_key_blocks_then_revision_reopens() {
        let mut s = store(&["w"], wide_caps());
        let k = one(&mut s);
        s.close(&k, true, "approved", T0 + 10);
        let e = s.create(&req("w", "x"), T0 + 20).unwrap_err();
        assert!(e.req == "DSK-5" && e.msg.contains("approved"));
        let mut r = req("w", "x");
        r.source_revision = "r2".into();
        assert!(s.create(&r, T0 + 20).is_ok());
        let later = T0 + 10 + 7 * 86_400;
        let mut s2 = store(&["w"], wide_caps());
        let k = s2.create(&req("w", "x"), T0).unwrap().key;
        s2.close(&k, true, "approved", T0);
        assert!(
            s2.create(&req("w", "x"), later).is_ok(),
            "after 7 days the key reopens"
        );
    }

    #[test]
    fn expiry_skips_money_and_external_due() {
        let mut s = store(&["w"], wide_caps());
        let plain = one(&mut s);
        let mut m = req("w", "money");
        m.options = vec![AskOption {
            label: "pay".into(),
            effect: "spend".into(),
            undo: None,
        }];
        let money = s.create(&m, T0).unwrap().key;
        let mut d = req("w", "due");
        d.due_at = Some(T0 + 99 * 86_400);
        let due = s.create(&d, T0).unwrap().key;
        let gone = expiry::expire(&mut s, T0 + 60 * 86_400, 30 * 86_400);
        assert_eq!(gone, vec![plain]);
        assert!(s.get(&money).unwrap().state.is_open() && s.get(&due).unwrap().state.is_open());
    }

    #[test]
    fn queued_item_promotes_when_a_slot_frees() {
        let caps = Caps {
            per_role: 1,
            ..wide_caps()
        };
        let mut s = store(&["w"], caps);
        let a = s.create(&req("w", "a"), T0).unwrap();
        let b = s.create(&req("w", "b"), T0 + 1).unwrap();
        assert!(!a.queued && b.queued);
        let gate = rolekit::desk::caps::spawn_gate(&s, "w", "alpha", T0 + 2).unwrap_err();
        assert_eq!(gate.req, "DSK-7");
        assert!(
            rolekit::desk::caps::promote_queued(&mut s, T0 + 3).is_empty(),
            "no slot yet"
        );
        s.close(&a.key, true, "done", T0 + 4);
        assert_eq!(
            rolekit::desk::caps::promote_queued(&mut s, T0 + 5),
            vec![b.key.clone()]
        );
        assert!(s.get(&b.key).unwrap().holds_slot());
    }
}
