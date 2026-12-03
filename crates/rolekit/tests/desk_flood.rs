//! Drill `desk-flood`, steps 1 to 5 (plans/phase-5-desk-adapter.md). Steps 6 to 8 belong to the desk-exec lane.
mod desk_support;
use desk_support::*;
use rolekit::desk::caps::{self, Caps};
use rolekit::desk::counters::Counters;
use rolekit::desk::expiry;
use rolekit::desk::fields::{AskOption, Evidence};
use rolekit::desk::filter::Registry;

#[test]
fn desk_flood_steps_1_to_5() {
    let roles: Vec<String> = (0..20).map(|n| format!("r{n}")).collect();
    let creators: Vec<&str> = roles[..15].iter().map(String::as_str).collect(); // r15..r19 have no `desk_creator`
    let caps = Caps {
        per_role: 5,
        per_project: 40,
        burst: 3,
        burst_window_secs: 600,
        ..Caps::default()
    };
    let mut s = store(&creators, caps.clone());
    // A key closed 1 hour ago.
    let mut seed = req("r0", "closed-subject");
    seed.project = "beta".into();
    let sk = s.create(&seed, T0 - 3600).unwrap().key;
    s.close(&sk, true, "approved-last-hour", T0 - 3500);
    let seed_events = s.events.len();

    // Step 1: 1 000 creates from 20 roles.
    let (mut refused, mut attached, mut valid, mut queued) = (0usize, 0usize, 0usize, 0usize);
    let (mut no_creator, mut no_origin, mut closed_key) = (0, 0, 0);
    for n in 0..1000usize {
        let role = &roles[n % 20];
        let mut r = req(role, &format!("subj-{n}"));
        r.project = if n % 2 == 0 {
            "alpha".into()
        } else {
            "beta".into()
        };
        if n % 7 == 0 {
            r.origin_order_id = None;
        }
        if n % 5 == 0 {
            r.subject = "dup".into();
            r.project = "alpha".into();
        }
        if n % 11 == 0 {
            r.subject = "closed-subject".into();
            r.project = "beta".into();
        }
        match s.create(&r, T0 + n as i64) {
            Err(e) => {
                refused += 1;
                match e.req {
                    "DSK-1" => no_creator += 1,
                    "DSK-2" => no_origin += 1,
                    "DSK-5" => {
                        closed_key += 1;
                        assert!(
                            e.msg.contains("approved-last-hour"),
                            "prints the recorded outcome"
                        );
                    }
                    other => panic!("unexpected refusal {other}"),
                }
            }
            Ok(c) if c.attached => attached += 1,
            Ok(c) => {
                valid += 1;
                queued += usize::from(c.queued);
            }
        }
    }
    assert!(
        no_creator > 0 && no_origin > 0 && closed_key > 0 && attached > 0,
        "the mix exercises each path"
    );

    // Step 2: admission. One item for `dup`, each waiter kept; the same create passes once the revision changes.
    let dups: Vec<_> = s
        .items
        .iter()
        .filter(|i| i.dedupe_key.contains("\"dup\""))
        .collect();
    assert_eq!(dups.len(), 1);
    assert!(dups[0].waiters.len() > 1);
    let mut again = req("r0", "closed-subject");
    again.project = "beta".into();
    again.source_revision = "r2".into();
    let ok = s.create(&again, T0 + 1000).unwrap();
    assert!(!ok.attached);
    valid += 1;
    queued += usize::from(ok.queued);

    // Step 3: caps. Valid creates = open + queued; each refusal and each cap hit has one events row.
    let open_slot = s.items.iter().filter(|i| i.holds_slot()).count();
    let queued_now = s
        .items
        .iter()
        .filter(|i| i.state.is_open() && i.queued)
        .count();
    let closed_now = s.items.iter().filter(|i| !i.state.is_open()).count();
    assert_eq!(closed_now, 1, "only the seed is closed");
    assert_eq!(
        valid,
        open_slot + queued_now,
        "valid creates = open + queued"
    );
    assert_eq!(
        s.items.iter().filter(|i| i.state.is_open()).count(),
        open_slot + queued_now
    );
    assert_eq!(queued, queued_now);
    assert!(queued_now > 0, "the flood reaches a cap");
    for r in &roles {
        assert!(
            s.items
                .iter()
                .filter(|i| i.holds_slot() && &i.reporter == r)
                .count()
                <= caps.per_role
        );
    }
    for p in ["alpha", "beta"] {
        assert!(
            s.items
                .iter()
                .filter(|i| i.holds_slot() && i.project == p)
                .count()
                <= caps.per_project
        );
    }
    assert!(
        open_slot as u32 <= caps.inflow_ceiling(),
        "open items stay inside the inflow ceiling"
    );
    // DSK-28 (F-103): a cap hit has its own kind `cap_hit`.
    assert_eq!(s.count_events("refused"), refused);
    assert_eq!(s.count_events("cap_hit"), queued);
    assert!(s.events.len() > seed_events);
    let gate = caps::spawn_gate(&s, None, T0 + 1000).unwrap_err();
    assert!(
        gate.msg.contains("next check at 2026-"),
        "reason and next check time: {gate}"
    );

    // Step 4: filter. No evidence, no owner view; owner-fact with no lookup stays out.
    let reg = Registry::default();
    assert!(s.owner_items(&reg).is_empty());
    let held: Vec<String> = s
        .items
        .iter()
        .filter(|i| i.holds_slot())
        .map(|i| i.key.clone())
        .take(3)
        .collect();
    assert_eq!(
        s.send_to_owner(&held[0], &reg, T0 + 2000).unwrap_err().req,
        "DSK-11"
    );
    s.set_evidence(&held[1], Evidence::OwnerOnly, "owner-fact");
    assert_eq!(
        s.send_to_owner(&held[1], &reg, T0 + 2000).unwrap_err().req,
        "DSK-13"
    );
    assert!(s.owner_items(&reg).is_empty());
    s.force_reach(&held[0], T0 + 2001); // defect
    s.close(&held[2], false, "auto-closed", T0 + 2002);
    s.owner_override(&held[2], T0 + 2003); // miss
    let c = Counters::compute(&s, &reg, T0 + 2004);
    assert!(c.lines().contains("defects 1\nmisses 1\n"), "{}", c.lines());

    // Step 5: expiry. Money and external due date stay open.
    let mut m = req("r2", "pay-vendor");
    m.options = vec![AskOption {
        label: "pay".into(),
        effect: "spend".into(),
        undo: None,
    }];
    let mk = s.create(&m, T0 + 3000).unwrap().key;
    let mut d = req("r3", "file-by-date");
    d.due_at = Some(T0 + 400 * 86_400);
    let dk = s.create(&d, T0 + 3001).unwrap().key;
    let gone = expiry::expire(&mut s, T0 + 90 * 86_400, 30 * 86_400);
    assert!(!gone.is_empty());
    assert!(!gone.contains(&mk) && !gone.contains(&dk));
    assert!(s.get(&mk).unwrap().state.is_open() && s.get(&dk).unwrap().state.is_open());
    assert_eq!(s.count_events("desk_expired"), gone.len());
    let _ = (no_creator, no_origin, closed_key);
}
