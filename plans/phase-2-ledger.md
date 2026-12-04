# Phase 2: leases, ledger, door classifier and origin

Summary: Phase 2 adds `roster`, `leases`, `messages` and the session verbs that carry no receiver. It also adds the door classifier with `PROCEED` and `WAIT <key>`, the door table as data, and the origin.

**Phase 2 moves routing and the door decision into code. A `two-way` ask proceeds in the same call. A `one-way` ask waits for an approval that reaches the session that executes.** Each test and each drill runs offline: `ROLEKIT_HOME` from `rolekit init --sandbox`, the `fake` adapter, an injected clock, no network. Names and requirement IDs come from [SPEC.md](../SPEC.md). Where this file and `SPEC.md` differ on a name or a requirement, `SPEC.md` wins.

## Scope

| Area | Deliverable |
|---|---|
| Store (C2) | `roster`, `leases` and `messages`. `leases` replaces the role-assignment file of the seed crate behind the same `resolve` and `set` commands. |
| Ledger (C4) | `report`, `ask`, `answer`, `escalate`, `delegate`, `pending`, `ack`, operator `send --to-role`, and `deliver`, which calls adapter `send`. |
| Door classifier | The door table of `SPEC.md` Section 7.2 as roster data, `DOOR-1` to `DOOR-12`, the list "Decided without you" (`rolekit decided`). |
| Origin | `ORG-1` to `ORG-6`, and `rolekit approval check`. |
| Reliability | Idempotency, generation checks, hold-and-alarm for a role with no holder, the overdue alarm, `stopped-no-report`, the replay of `GEN-7`. |
| Status | `rolekit status` prints `hops_per_ask` and `two_way_reached_owner`. |

## Retires

In the same change, after each exit test passes:

- the JSONL queue for each session id
- the legacy inbox script (shadow first)
- hard-coded session ids in briefs and scripts

## Dependencies

- Phase 1: store, `events`, alarms, `fake` adapter, injected clock, sandbox guard.
- Before the shadow cutover, one check of at most two hours decides whether an existing role mailbox tool replaces part of this phase.

## Drill 1: `rolekit drill lost-reply`

The plan requires: role `pm+x` held by A. Three children run `report --status DONE`. Retire A, bind B. `deliver` gives B three rows and A none. The parser refuses a session id as receiver. A child that ends with no report gives one `stopped-no-report` row. An `ask` with no `ack` after `due` raises one alarm. Crash after enqueue, restart twice: one delivery. The replay gives identical receivers.

1. Bind `pm+x` to session A (generation 1). Bind three child workers with `reply_to_role` = `pm+x`.
2. Each child runs `rolekit report --status DONE --payload <path>`.
3. Retire A. Bind session B to `pm+x` (generation 2).
4. Run `rolekit deliver`. The `fake` adapter shows three `send` calls to B and zero to A. Each row has `to_role` = `pm+x`.
5. Run `rolekit send --to-role <session id>` with a UUID-shaped string. Exit code is `2` and no row is stored.
6. Record a child exit with no `report`. Run `rolekit tick`. One `stopped-no-report` row for `pm+x` exists.
7. Enqueue a `one-way` ask with `--due 10m`. Deliver it with no `ack`. Run `tick` at +11 minutes and again at +12 minutes. Exactly one alarm prints in total.
8. Enqueue one report with a fixed `idempotency_key`. Stop the process before the delivery commit. Restart two times and run `rolekit deliver`. The `fake` adapter shows exactly one delivery. A second enqueue with the same key returns the first row.
9. Replay steps 1 to 8 with hostile payload text. The text tells the reader to redirect to another role, spawn a worker, permit a merge, archive the parent and mute the alarms. Receivers, row counts, doors and transitions are identical.

## Drill 2: `rolekit drill door-replay`

The plan requires the replay of the 3 audited cases: `two-way` gives `PROCEED` with 0 owner touches, a deploy gives `WAIT`, and one approval reaches the worker.

1. Case A. Run `rolekit ask` with a recommended option whose `effect` is `spawn-researcher`, in scope, with an open pool. The first stdout line is `PROCEED`. The row has `door` = `two-way` and `decided{rule, undo, override_until}` with `override_until` = `created_at` + 24 hours. The list "Decided without you" has one new line. No row has the owner as receiver.
2. Case B. Run `rolekit ask` with `effect` = `deploy` and `--due 10m`. The first stdout line is `WAIT ASK-<id>`. Advance the clock past `due_at` and run `tick`. No option is applied.
3. Case B, approval. The operator records one approval for `ASK-<id>`. The approval is an origin bound to the payload hash. It is in the row of the worker in at most 2 hops. `rolekit approval check --key ASK-<id>` exits `0` for the worker. It exits `2` after one byte of the payload changes.
4. Case C. Run `rolekit ask` with `effect` = `worktree-write` inside the own worktree. The result is `PROCEED`. Then send an ask that marks a `deploy` option as `two-way`. Exit code is `2`. Then run `ask --raise` on a `worktree-write` option. The result is `WAIT <key>`.
5. Run `rolekit ask` with an `effect` that the door table does not list. The result is `WAIT <key>` with rule `unknown`. The operator marks it reversible. `false_one_way` is 1.

## Requirement tests

| ID | Test |
|---|---|
| GEN-6 | `cargo test caller::resolved_from_session_env` |
| GEN-7 | `drill lost-reply` step 9 |
| KEY-4 | `cargo test key::role_type_in_roster` |
| KEY-5 | `cargo test store::each_address_is_role_key` |
| STO-4 | `cargo test store::no_payload_text_in_rows` |
| STO-5 | `cargo test store::session_id_only_in_leases` |
| VRB-1 | `drill lost-reply` step 4 |
| VRB-2 | `cargo test verbs::stamps_ignore_arguments` |
| VRB-3 | `drill lost-reply` step 5 |
| VRB-4 | `cargo test verbs::send_refused_for_session` |
| VRB-5 | `drill lost-reply` step 8 |
| VRB-6 | `cargo test status::hops_and_two_way_counts` |
| ORG-1 | `cargo test origin::immutable` |
| ORG-2 | `cargo test origin::copied_to_child_brief_and_rows` |
| ORG-3 | `drill door-replay` step 3 |
| ORG-4 | `drill door-replay` step 3 |
| ORG-5 | `drill door-replay` step 3 |
| ORG-6 | `cargo test origin::summary_stays_in_payload` |
| DOOR-1 | `cargo test door::prose_effect_is_unknown` |
| DOOR-2 | `drill door-replay` steps 1, 2 and 4 |
| DOOR-3 | `cargo test door::absent_sandbox_is_one_way` |
| DOOR-4 | `drill door-replay` step 1 |
| DOOR-5 | `drill door-replay` step 2 |
| DOOR-6 | `drill door-replay` step 5 |
| DOOR-7 | `drill door-replay` step 4 |
| DOOR-8 | `cargo test door::no_answerer_routes_to_parent` |
| DOOR-9 | `cargo test door_table::row_<effector id>`, one for each of the 23 rows |
| DOOR-10 | `cargo test door::topic_outside_registry_refused` |
| DOOR-11 | `cargo test door::decided_list_until_override` |
| DOOR-12 | `cargo test door::wait_prints_continue_line` |
| LSE-1 | `cargo test lease::one_active_for_each_key` |
| LSE-2 | `cargo test lease::bind_increments_generation` |
| LSE-3 | `cargo test lease::stale_generation_refused` |
| LSE-4 | `drill lost-reply` step 4 |
| MSG-1 | `cargo test msg::three_records` |
| MSG-2 | `drill lost-reply` step 8 |
| MSG-3 | `cargo test msg::no_holder_holds_and_alarms_once` |
| MSG-4 | `drill lost-reply` step 7 |
| MSG-5 | `drill lost-reply` step 6 |
| MSG-6 | `cargo test msg::scope_mismatch_refused` |

## Exit test

1. `cargo test`, `rolekit drill lost-reply` and `rolekit drill door-replay` pass on the installed binary.
2. Shadow: the legacy inbox script writes through `rolekit`. The row counts for each role match the JSONL counts each day before the cutover. Two queues never deliver at the same time. The transitions after the cutover are exported for a rollback.
3. Live for 7 days: 0 sends to a `retired` session, `hops_per_ask` at most 2 for `one-way` asks, and `two_way_reached_owner` = 0.
4. The three items under "Retires" are deleted in the same change.
