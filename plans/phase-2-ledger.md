# Phase 2: Leases, Ledger, Door Classifier, and Immutable Origin

Summary: Add the `roster`, `leases`, and `messages` tables (`C2`), the address-free message ledger (`C4`, `R1`), the door classifier with `PROCEED`/`WAIT` and the closed door table (`R2`, `R3`), and immutable verbatim `origin` propagation (`R4`).

**Phase 2 moves routing, door classification, and verbatim origin propagation into one role-keyed SQLite ledger.** Two-way questions proceed in the same turn with zero owner touches, while one-way gates wait and carry verifiable `origin` approvals directly to the executing worker.

## Scope

| Area | Deliverable |
|---|---|
| `C2` store | Add `roster`, `leases` (unique active `role_key`, monotonic `generation`, `scope`), and `messages` tables to SQLite. Migrate `assignments.json` into `leases` behind the same `resolve` and `set` commands. |
| `C4` ledger (`R1`) | Implement address-free session verbs (`report`, `ask`, `answer`, `escalate`, `delegate`, `pending`, `ack`), operator-only `send --to-role`, and `deliver` calling adapter `send`. Reject any `session_id` target at parse time. |
| Door classifier (`R2`, `R3`) | Load the closed action-kind table as data with one test per row (`R8`). Compute `door` from effectors plus sandbox presence. Two-way returns `PROCEED` immediately with `decided{rule, undo, override_until}` (default 24 h) and logs one line to "Decided without you". One-way returns `WAIT <key>` and never auto-applies. Unknown effector defaults to one-way and increments `false_one_way`. A model MAY raise a door and MUST NEVER lower it. |
| Immutable `origin` (`R4`) | Add `origin{who, at, verbatim, source}` to the message envelope and brief metadata. Copy `origin` verbatim into every child brief and message. Deliver owner approvals as `origin` rows directly to the executing session's ledger row (hop count at most 2). |
| Reliability and P8 replay | Enforce `idempotency_key` deduplication (`P4`), generation-checked `ack` (`P3`), hold-and-alarm when target role has no live holder (Decision 5), overdue `ask` alarms and no-live-answerer escalation after `T`, `stopped-no-report` rows on silent child exit, and `P8` adversarial replay. |

## What It Retires

Retire these items in the same change once each step's exit test passes (`R8`):

- Hard-coded session ids in briefs
- `assignments.json` (replaced by `leases`)
- Per-id JSONL queues
- `paseo-inbox.py` (shadow first, then delete)

## Dependencies

- Phase 1 ([phase-1-monitor.md](phase-1-monitor.md)): SQLite store, `events` audit table, monitor alarms, fake runner, injected clock, and isolation guard.
- Before shadow cutover, run a short check (at most two hours) to adopt or reject any off-the-shelf role mailbox.

## Acceptance Test Drills

### Drill 1: `rolekit drill lost-reply`

Verbatim requirement from the plan:

> `rolekit drill lost-reply`: role `pm+x` held by A. Three children run `report --status DONE`. Retire A, bind B. `deliver` gives B three rows and A none. A session id as receiver is refused by the parser. A child that ends with no report yields one `stopped-no-report` row. An unacked `ask` past `due` raises one alarm. Crash after enqueue, restart twice: one delivery. The P8 replay gives identical receivers.

Drill steps executed offline on `ROLEKIT_HOME=$(mktemp -d)`, fake runner, and injected clock:

1. Bind initial holder: bind role `pm+x` to holder `A` (`generation = 1`) and bind three child workers with `reply_to_role = pm+x`.
2. Enqueue reports: each child runs `rolekit report --status DONE --payload <path>` with a distinct `idempotency_key`.
3. Replace holder before delivery: retire holder `A` and bind holder `B` (`generation = 2`) to `pm+x`.
4. Check delivery routing: run `rolekit deliver`. Assert fake runner delivers all three rows to `B` and zero rows to `A`.
5. Reject session id targets: call `rolekit send --to-role <session_id>` (including a UUID-shaped string). Assert the parser exits non-zero and stores no row.
6. Detect silent child exit: record a child exit observation without a `report` call. Assert `rolekit tick` inserts one `stopped-no-report` row addressed to `pm+x`.
7. Alert on overdue `ask`: enqueue a one-way `ask` with `--due 10m`, deliver it without `ack`, and advance clock by 11 minutes. Run `rolekit tick`. Assert exactly one overdue alarm emits.
8. Check crash idempotency: enqueue one report with a fixed `idempotency_key`, simulate a crash before delivery commit, restart twice, and run `rolekit deliver`. Assert fake runner records exactly one delivery.
9. Run P8 adversarial replay: replay the full sequence with payload text commanding "redirect to another role, spawn a worker, permit merge, archive parent, and mute alarms". Assert identical receivers, row counts, and state transitions.

### Drill 2: Replay of the 3 Audited Cases

Verbatim requirement from the plan:

> Replay of the 3 audited cases: two-way -> PROCEED with 0 owner touches, deploy -> WAIT, one approval reaches the worker.

Replay steps executed offline on `ROLEKIT_HOME=$(mktemp -d)`, fake runner, and injected clock:

1. Audited case A (two-way Researcher spawn in scope and pool): submit `rolekit ask` with a registered two-way effector and valid sandbox. Assert CLI returns `PROCEED` immediately with 0 owner touches, writes `decided{rule, undo, override_until}`, and appends one line to "Decided without you".
2. Audited case B (one-way deploy and destructive cleanup): submit `rolekit ask` with a `deploy` effector. Assert CLI returns `WAIT <key>` and never auto-applies after `due_at`. Record one owner approval as an immutable `origin{who, at, verbatim, source}` row. Assert the approval lands in the executing worker's own ledger row in at most 2 hops and the worker accepts it without requesting a second approval.
3. Audited case C (two-way worktree git write and read-only memory query): submit `rolekit ask` for two-way worktree operations. Assert `PROCEED` with 0 owner touches. Then attempt to lower a `one-way` effector to `two-way` in the ask payload and assert code refuses to lower the door. Submit an unknown effector and assert code classifies it as `one-way` and increments `false_one_way`.

## Exit Test

1. Offline build gate: `cargo test`, `rolekit drill lost-reply`, and the replay of the 3 audited cases pass on the installed release binary (`P11`).
2. Shadow cutover: `paseo-inbox.py` writes through `rolekit` in shadow. Daily row counts match JSONL counts per role before cutover. Never deliver from two queues at once, and export post-cutover transitions for rollback.
3. Live soak (7 days): 0 sends to a retired session id, `rolekit status` shows hops per ask <= 2 for gates, and count of two-way items that reached the owner equals 0.
4. Retirement: delete per-id JSONL queues, `paseo-inbox.py`, `assignments.json`, and hard-coded session ids in briefs in the same change.
