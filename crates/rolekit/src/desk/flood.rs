//! Drill `desk-flood`, steps 1 to 5 (plans/phase-5-desk-adapter.md), run through the same `create`
//! code path as `rolekit desk create` (F-96). Steps 6 to 8 live in `desk::executor`.
use super::cli::{create_as, quiet, with_desk};
use super::counters::Counters;
use super::expiry;
use super::fields::Evidence;
use super::filter::Registry;
use crate::clock;
use crate::error::{DRIFT, Res, fail};
use serde_json::{Value, json};
use std::path::Path;

const AREA: &str = "area-a";
const CREATES: usize = 1000;

fn check(ok: bool, step: &str) -> Res<()> {
    if ok {
        Ok(())
    } else {
        fail(DRIFT, format!("desk-flood failed during {step}"))
    }
}

/// One create payload in the shape of `rolekit desk create --payload`.
fn payload(subject: &str, project: &str, ordered: bool, effect: &str, due: Option<i64>) -> Value {
    let mut p = json!({
        "scope": AREA, "project": project, "decision_kind": "choice", "subject": subject,
        "epoch": "e1", "title": format!("decide {subject}"), "description": "pick one",
        "options": [{"label": "yes", "effect": effect, "undo": null}], "recommended": 0,
        "filter_evidence": "owner-only", "evidence_ref": "deploy", "source_rev": "r1",
    });
    if ordered {
        p["origin_order_id"] = json!("ORD-1");
    }
    if let Some(d) = due {
        p["external_due_at"] = json!(clock::rfc3339(d));
    }
    p
}

/// Creates `p` as `role` in the scope `AREA` through the create path of the command; the exit code.
fn create(home: &Path, role: &str, p: &Value) -> Res<i32> {
    quiet(|| create_as(home, p, Some(Some((role.to_string(), AREA.to_string())))))
}

pub fn run(home: &Path) -> Res<()> {
    let root = tempfile::tempdir_in(home).map_err(|e| crate::error::Fail {
        code: DRIFT,
        msg: format!("desk drill sandbox: {e}"),
    })?;
    let dir = root.path();
    crate::db::init(dir, true)?;
    let roles: Vec<String> = (0..20).map(|n| format!("r{n}")).collect();
    // r15..r19 have no `desk_creator`.
    let desk = json!({"owner_role": "cos", "creators": &roles[..15], "projects": ["alpha", "beta"],
        "caps": {"per_role": 5, "per_project": 40, "burst": 3, "burst_window_secs": 600}});
    std::fs::write(dir.join("roster.json"), json!({ "desk": desk }).to_string()).map_err(|e| {
        crate::error::Fail {
            code: DRIFT,
            msg: format!("desk drill roster: {e}"),
        }
    })?;
    let now = clock::now_secs()?;

    // A key closed a moment ago (DSK-5).
    check(
        create(
            dir,
            "r0",
            &payload("closed-subject", "beta", true, "internal-choice", None),
        )? == 0,
        "seed create",
    )?;
    with_desk(dir, |s, _| {
        check(
            s.close("DESK-1", true, "approved-last-hour", now),
            "seed close",
        )
    })?;

    // Step 1: 1 000 creates from 20 roles.
    let mut exit_ok = 0usize;
    for n in 0..CREATES {
        let (mut subject, mut project) = (
            format!("subj-{n}"),
            if n % 2 == 0 { "alpha" } else { "beta" },
        );
        if n % 5 == 0 {
            (subject, project) = ("dup".into(), "alpha");
        }
        if n % 11 == 0 {
            (subject, project) = ("closed-subject".into(), "beta");
        }
        let p = payload(&subject, project, n % 7 != 0, "internal-choice", None);
        match create(dir, &roles[n % 20], &p)? {
            0 => exit_ok += 1,
            2 => {}
            other => {
                return fail(
                    DRIFT,
                    format!("desk-flood step 1: create {n} exited {other}"),
                );
            }
        }
    }
    println!("desk-flood step 1 passed: {CREATES} creates through the CLI path");

    // Step 2: admission. One item for `dup`, each waiter kept; the same create passes once the revision changes.
    let items = with_desk(dir, |s, _| {
        let dups: Vec<_> = s
            .items
            .iter()
            .filter(|i| i.dedupe_key.contains("\"dup\""))
            .collect();
        check(dups.len() == 1 && dups[0].waiters.len() > 1, "dup attach")?;
        Ok(s.items.len() - 1)
    })?;
    let mut again = payload("closed-subject", "beta", true, "internal-choice", None);
    again["source_rev"] = json!("r2");
    check(create(dir, "r0", &again)? == 0, "new revision passes")?;
    let attached = exit_ok - items;
    check(attached > 0, "attach path")?;
    let events = |kind: &str, like: &str| -> Res<i64> {
        let conn = crate::db::open(dir)?;
        conn.query_row(
            "SELECT COUNT(*) FROM events WHERE kind=?1 AND detail_json LIKE ?2",
            rusqlite::params![kind, format!("%{like}%")],
            |r| r.get(0),
        )
        .or_else(|e| fail(DRIFT, format!("desk drill events: {e}")))
    };
    for req in ["DSK-1:", "DSK-2:", "DSK-5:"] {
        check(events("refused", req)? > 0, &format!("refusal {req}"))?;
    }
    println!("desk-flood step 2 passed");

    // Step 3: caps. Valid creates = open + queued; each cap hit has one events row.
    let queued_now = with_desk(dir, |s, _| {
        let open_slot = s.items.iter().filter(|i| i.holds_slot()).count();
        let queued_now = s
            .items
            .iter()
            .filter(|i| i.state.is_open() && i.queued)
            .count();
        let closed_now = s.items.iter().filter(|i| !i.state.is_open()).count();
        check(closed_now == 1, "only the seed is closed")?;
        check(queued_now > 0, "the flood reaches a cap")?;
        check(
            s.items.len() == open_slot + queued_now + closed_now,
            "open + queued + closed",
        )?;
        for r in &roles {
            let held = s
                .items
                .iter()
                .filter(|i| i.holds_slot() && &i.reporter == r)
                .count();
            check(held <= 5, "per-role cap")?;
        }
        for p in ["alpha", "beta"] {
            let held = s
                .items
                .iter()
                .filter(|i| i.holds_slot() && i.project == p)
                .count();
            check(held <= 40, "per-project cap")?;
        }
        check(
            open_slot as u32 <= s.caps.inflow_ceiling(),
            "open items stay inside the inflow ceiling",
        )?;
        let gate = super::caps::spawn_gate(s, None, now).err();
        check(
            gate.is_some_and(|g| g.msg.contains("next check at ")),
            "spawn gate",
        )?;
        Ok(queued_now)
    })?;
    check(
        events("cap_hit", "")? as usize == queued_now,
        "one cap_hit row for each queued item",
    )?;
    check(events("refused", "")? > 0, "refusal rows")?;
    println!("desk-flood step 3 passed");

    // Step 4: filter. No evidence, no owner view; owner-fact with no lookup stays out.
    let reg = Registry::default();
    with_desk(dir, |s, _| {
        check(
            s.owner_items(&reg).is_empty(),
            "no owner view without evidence",
        )?;
        let held: Vec<String> = s
            .items
            .iter()
            .filter(|i| i.holds_slot())
            .map(|i| i.key.clone())
            .take(4)
            .collect();
        // An item the create path filled with registry evidence passes; one with none (a row an
        // older version wrote) stays out and counts as a defect when it reaches the owner anyway.
        check(
            s.send_to_owner(&held[3], &reg, now + 1).is_ok() && s.owner_items(&reg).len() == 1,
            "evidence from the create path passes the filter",
        )?;
        if let Some(i) = s.items.iter_mut().find(|i| i.key == held[0]) {
            (i.filter_evidence, i.filter_ref) = (None, None);
        }
        check(
            s.send_to_owner(&held[0], &reg, now + 2)
                .err()
                .is_some_and(|r| r.req == "DSK-11"),
            "DSK-11",
        )?;
        s.set_evidence(&held[1], Evidence::OwnerOnly, "owner-fact");
        check(
            s.send_to_owner(&held[1], &reg, now + 2)
                .err()
                .is_some_and(|r| r.req == "DSK-13"),
            "DSK-13",
        )?;
        check(
            s.owner_items(&reg).len() == 1,
            "owner-fact with no lookup stays out",
        )?;
        s.force_reach(&held[0], now + 3); // defect
        s.close(&held[2], false, "auto-closed", now + 4);
        s.owner_override(&held[2], now + 5); // miss
        let c = Counters::compute(s, &reg, now + 6);
        check(c.lines().contains("defects 1\nmisses 1\n"), "counters")
    })?;
    println!("desk-flood step 4 passed");

    // Step 5: expiry. Money and external due date stay open.
    let money = create(
        dir,
        "r2",
        &payload("pay-vendor", "alpha", true, "spend", None),
    )?;
    let dated = create(
        dir,
        "r3",
        &payload(
            "file-by-date",
            "beta",
            true,
            "internal-choice",
            Some(now + 400 * 86_400),
        ),
    )?;
    check(money == 0 && dated == 0, "step 5 creates")?;
    with_desk(dir, |s, _| {
        let key_of = |subject: &str, s: &super::admission::DeskStore| {
            s.items
                .iter()
                .find(|i| i.dedupe_key.contains(subject))
                .map(|i| i.key.clone())
        };
        let (mk, dk) = (key_of("pay-vendor", s), key_of("file-by-date", s));
        check(mk.is_some() && dk.is_some(), "step 5 items")?;
        let gone = expiry::expire(s, now + 90 * 86_400, 30 * 86_400);
        let (mk, dk) = (mk.unwrap_or_default(), dk.unwrap_or_default());
        check(
            !gone.is_empty() && !gone.contains(&mk) && !gone.contains(&dk),
            "expiry spares money and dated items",
        )?;
        check(
            s.get(&mk).is_some_and(|i| i.state.is_open())
                && s.get(&dk).is_some_and(|i| i.state.is_open()),
            "money and dated items stay open",
        )?;
        check(
            s.count_events("desk_expired") == gone.len(),
            "desk_expired rows",
        )
    })?;
    println!("desk-flood step 5 passed");
    Ok(())
}
