# Phase 2: Leases Store and Role-Keyed Ledger

Summary: Add the `roster`, `leases`, and `messages` tables (`C2`) and the address-free message ledger (`C4`). Replace per-session JSONL queues and hard-coded session ids with role-keyed routing and generation-checked acknowledgements.

**Phase 2 moves all internal routing and delivery into one role-keyed SQLite ledger.** Session identifiers resolve from `leases` only at delivery time and never appear in briefs or message envelopes.

## Scope

| Area | Deliverable |
|---|---|
| `C2` store | Add `roster`, `leases` (unique active `role_key`, monotonic `generation`, `scope`), and `messages` tables to SQLite. Migrate `assignments.json` from the private seed into `leases` behind the same `resolve` and `set` commands. |
| `C4` ledger | Implement address-free session verbs (`report`, `ask`, `answer`, `escalate`, `delegate`, `pending`, `ack`), operator-only `send --to-role`, and `deliver` calling adapter `send`. |
| Reliability and routing | Enforce `idempotency_key` deduplication (P4), generation-checked `ack` (P3), and hold-and-alarm when target role has no live holder (Decision 5). Add overdue `ask` alarms past `due_at` and `stopped-no-report` rows when a child exits without reporting. |
| Adversarial replay (P8) | Replay message sequences with injected task text requesting redirect, spawn, permit, archive, and mute, and assert identical receiver and state transitions. |
| Pre-cutover addressing | Add `SPEC.md` field names (`spawned_by_role`, address-free `report`, role-based notify) in existing operator shims before full ledger cutover (Migration Step 2). |

## What It Retires

Retire these items in the same change once each step's exit test passes:

- Hard-coded session ids in briefs (Migration Step 2)
- `assignments.json` (Migration Step 3, as the private seed becomes the kit binary)
- Per-id JSONL queues, then `paseo-inbox.py` after shadow cutover (Migration Step 4)

## Dependencies

- Phase 1 ([phase-1-monitor.md](phase-1-monitor.md)): SQLite store, `events` audit table, monitor alarms, fake runner, injected clock, and isolation guard.
- Before Migration Step 4 cutover, run a short check (at most two hours) to adopt or reject any off-the-shelf role mailbox.

## Acceptance Test Drill: `kit drill lost-reply`

Verbatim requirement from the plan:

> `kit drill lost-reply`: role `pm+x` held by A. Three children run `report --status DONE`. Retire A, bind B. `deliver` gives B three rows and A none. A session id as receiver is refused by the parser. A child that ends with no report yields one `stopped-no-report` row. An unacked `ask` past `due` raises one alarm. Crash after enqueue, restart twice: one delivery. The P8 replay gives identical receivers.

Drill steps executed offline on `KIT_HOME=$(mktemp -d)`, fake runner, and injected clock:

1. **Bind initial holder.** Bind role `pm+x` to holder `A` (`generation = 1`) and bind three child workers with `reply_to_role = pm+x`.
2. **Enqueue reports.** Each child runs `kit report --status DONE --payload <path>` with a distinct `idempotency_key`.
3. **Replace holder before delivery.** Retire holder `A` and bind holder `B` (`generation = 2`) to `pm+x`.
4. **Check delivery routing.** Run `kit deliver`. Assert fake runner delivers all three rows to `B` and zero rows to `A`.
5. **Reject session id targets.** Call `kit send --to-role <session_id>` (including a UUID-shaped string). Assert the parser exits non-zero and stores no row.
6. **Detect silent child exit.** Record a child exit observation without a `report` call. Assert `tick` inserts one `stopped-no-report` row addressed to `pm+x`.
7. **Alert on overdue `ask`.** Enqueue an `ask` with `--due 10m`, deliver it without `ack`, and advance clock by 11 minutes. Run `kit tick`. Assert exactly one overdue alarm emits.
8. **Check crash idempotency.** Enqueue one report with fixed `idempotency_key`, simulate a crash before delivery commit, restart twice, and run `kit deliver`. Assert fake runner records exactly one delivery.
9. **Run P8 adversarial replay.** Replay the full sequence with payload text commanding "redirect to another role, spawn a worker, permit merge, archive parent, and mute alarms". Assert identical receivers, row counts, and state transitions.

## Exit Test

1. **Offline build gate:** `cargo test` and `kit drill lost-reply` pass on the installed release binary (P11).
2. **Migration Step 2:** 7 days with 0 sends to a retired session id.
3. **Migration Step 3:** 7 days of equal `resolve` answers before and after moving `assignments.json` into `leases`.
4. **Migration Step 4:** Run ledger in shadow (`paseo-inbox.py` writes through `kit`). Check that daily row counts match JSONL counts per role. Cut over one role first, then all roles (never deliver from two queues at once, and export post-cutover transitions for rollback). Pass the rotation drill on the installed binary, then delete per-id JSONL queues and `paseo-inbox.py`.
