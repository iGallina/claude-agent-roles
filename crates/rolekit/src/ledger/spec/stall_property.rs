//! The stall property over every short event sequence: a child that is idle, has an order with no
//! report, has no row that will wake it and no open wait that someone else owes, has given its owner
//! one row for that holder. The oracle below keeps its own account of orders, reports and waits and
//! never asks the rule under test.
//!
//! Every sequence starts from `am+x` → `pm+x` → `worker+a`, both children with an acked order.
//! After each event the store runs `deliver` and `tick`; after the last one it settles. States that
//! differ only in their clock are explored once.
use super::stall_model::{ALL, Ev, Run, Store};
use std::collections::HashSet;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

const DEPTH: usize = 5;

/// The run of `seq`; false when its last event cannot happen.
fn replay(store: Store, seq: &[Ev]) -> (Run, bool) {
    let mut r = Run::new(store);
    let possible = seq.iter().all(|ev| r.apply(*ev));
    (r, possible)
}

/// A new state: its events and who stayed silent.
type Found = (Vec<Ev>, Vec<&'static str>);

/// The states one event past `prefixes`, in a fixed order whatever the threads do.
fn level(prefixes: &[Vec<Ev>], seen: &Mutex<HashSet<String>>) -> Vec<Found> {
    let next: Vec<Vec<Ev>> = prefixes
        .iter()
        .flat_map(|p| {
            ALL.iter().map(move |e| {
                let mut s = p.clone();
                s.push(*e);
                s
            })
        })
        .collect();
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
    let at = AtomicUsize::new(0);
    let mut found: Vec<(usize, Found)> = std::thread::scope(|scope| {
        let parts: Vec<_> = (0..threads)
            .map(|_| {
                scope.spawn(|| {
                    let mut store = Store::new();
                    let mut out = vec![];
                    loop {
                        let i = at.fetch_add(1, Ordering::Relaxed);
                        let Some(seq) = next.get(i) else { break };
                        let (mut r, possible) = replay(store, seq);
                        if possible && seen.lock().unwrap().insert(r.signature()) {
                            r.settle();
                            out.push((i, (seq.clone(), r.silent())));
                        }
                        store = r.store();
                    }
                    out
                })
            })
            .collect();
        parts.into_iter().flat_map(|t| t.join().unwrap()).collect()
    });
    found.sort_by_key(|f| f.0);
    found.into_iter().map(|f| f.1).collect()
}

#[test]
fn every_short_sequence_leaves_no_stalled_child_silent() {
    let seen = Mutex::new(HashSet::new());
    let mut prefixes: Vec<Vec<Ev>> = vec![vec![]];
    // Shortest failing sequences only: a failing state is not explored further.
    let mut failures: Vec<(Vec<Ev>, Vec<&str>)> = vec![];
    for _ in 0..DEPTH {
        let mut next = vec![];
        for (seq, silent) in level(&prefixes, &seen) {
            if silent.is_empty() {
                next.push(seq);
            } else {
                failures.push((seq, silent));
            }
        }
        prefixes = next;
    }
    let shown: Vec<String> = failures
        .iter()
        .take(40)
        .map(|(s, who)| format!("{s:?} silent: {who:?}"))
        .collect();
    assert!(
        failures.is_empty(),
        "{} states; {} silent sequences, the shortest:\n{}",
        seen.lock().unwrap().len(),
        failures.len(),
        shown.join("\n")
    );
}

/// The chains of the review, in full: longer than `DEPTH` once their prefix is counted, or cut off
/// above because a prefix of them already fails.
#[test]
fn the_sequences_of_the_review_leave_nobody_silent() {
    use Ev::*;
    let chains: [&[Ev]; 4] = [
        &[Ask, Escalate, Approve, Done, Ack],
        &[Ask, Route, Approve, Done, Ack],
        &[Idle, Rotate],
        &[Delegate, Idle, Rebind],
    ];
    let mut silent = vec![];
    for seq in chains {
        let (mut r, possible) = replay(Store::new(), seq);
        assert!(possible, "{seq:?}");
        r.settle();
        let who = r.silent();
        if !who.is_empty() {
            silent.push(format!("{seq:?} silent: {who:?}"));
        }
    }
    assert!(silent.is_empty(), "{}", silent.join("\n"));
}
