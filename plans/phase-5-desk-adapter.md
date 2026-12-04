# Phase 5: adapters, doctor, triage and the Owner Desk

Summary: Phase 5 connects `rolekit` to live harnesses with the `paseo` and `cli` adapters. It adds `doctor`, triage grouping and the outward receipt check. Then it builds the Owner Desk of `SPEC.md` Section 12 in shadow beside the legacy lists.

**The Owner Desk is the last deliverable of this phase. It becomes the only path to the owner only after one week in shadow and a count match with each legacy list.** Each test and each drill runs offline: `ROLEKIT_HOME` from `rolekit init --sandbox`, the `fake` adapter, an injected clock, no network. Names and requirement IDs come from [SPEC.md](../SPEC.md). Where this file and `SPEC.md` differ on a name or a requirement, `SPEC.md` wins.

## Scope, in build order

| Order | Area | Deliverable |
|---|---|---|
| 1 | Adapters (C13) | `adapters/paseo/` and `adapters/cli/`, each with a pinned runner version and a capability declaration. A recorded fixture replays `paseo` observations with no daemon. |
| 2 | `doctor` and `status` (C8) | `ADP-4`, `ADP-5`, and the counters of the Field names table. |
| 3 | Triage (C11) | `TRI-1`, `TRI-2`. |
| 4 | Outward receipt (C12) | `OUT-1` to `OUT-3`, with one probe for each channel. |
| 5 | Owner Desk | `DSK-1` to `DSK-40`: admission, dedupe key, caps, inflow ceiling, filter, counters, advisor promotion, typed executor, chat path, under-escalation audit, client boundary, fields, owner view, expiry, shadow. |

## Retires

Each item retires in the same change as its own shadow match, and not before:

- the legacy blocked list
- the legacy hand-kept owner-decisions file (the generated `desk.md` replaces it)
- the legacy later list
- the legacy staging file
- the legacy decision-list checker script
- the triage-session owner path

## Dependencies

- Phases 1 to 4.
- Owner gates: each change to the decisions UI, and each rule that lets an advisor answer more.

## Drill 1: `rolekit drill desk-flood`

The plan requires: 1 000 creates from 20 roles stay inside the caps, and each refusal is logged.

1. Send 1 000 `rolekit desk create` calls from 20 roles. The mix has valid creates, creates with no `origin_order_id`, duplicate dedupe keys, closed keys, and callers with no `desk_creator`.
2. Admission. Each caller with no `desk_creator` exits `2`. Each create with no `origin_order_id` and no recorded trigger with a live waiter exits `2`. Creates with one `dedupe_key` give one desk item that keeps each waiter. A create with a key closed less than 7 days ago exits `2` and prints the recorded outcome. The same create passes after the source revision changes.
3. Caps. Open desk items stay inside the role cap, the project cap, the burst cap and `inflow_ceiling`. Each desk item above a cap is queued. A spawn that adds work exits `2` with the reason and the next check time. Valid creates = open + queued desk items. Each refusal and each cap hit has one `events` row.
4. Filter. A desk item with no `hands` or `owner-only` registry record does not reach the owner view. An `owner-fact` item with no lookup record does not reach it. Force one such item through and one owner override of an item that closed without the owner. `rolekit status` prints `defects` 1 and `misses` 1.
5. Expiry. Advance the clock past each expiry time. A desk item with money and a desk item with an external due date are still open.
6. Chat path and audit. End a turn with a question to the owner that is outside the desk. The check converts it into a desk item or refuses it. Then replay a role whose escalation rate falls below 50 % of its rate in the last 28 days. Exactly one alarm prints.
7. Client boundary. Create desk items for `client-a` and `client-b`. Read each desk view and `desk.md` as a `client-b` reader. No `client-a` text is in the output.
8. Advisor. After 19 agreeing desk items, the slice is `shadow`. After the 20th, it qualifies. After 2 consecutive overrides, it is `shadow` again. A second slice returns to `shadow` after 2 overrides that are not consecutive in its last 20 desk items.

## Drill 2: `rolekit drill adapter --fixture paseo`

The plan requires: the replay of recorded observations (turn failure, manual archive, permission prompt, unsupported model) with no daemon never wakes the retired holder. The conformance suite passes on `fake` and `cli`. On a sandbox home, `rolekit doctor` lists zero literal session ids and prints each verb as `enforced`, `detected` or `open`.

1. Replay the fixture with no daemon. Each observation gives its transition. A turn failure gives a rotation. A manual archive gives a `vacant` lease with one alarm. An old permission prompt gives one `BLOCKED` row. An unsupported model gives a spawn refusal. The adapter shows zero `send` calls to a `retired` session.
2. Run the conformance suite on `fake` and on `cli`. The six calls pass on both.
3. Run `rolekit doctor`. It prints zero literal session ids and the installed SHA against the repository head. It prints each lease with no session, each session with no lease, and the desk count and oldest age. It prints one level for each of `spawn`, `send`, `report`, `rotate`, `archive`, `gate`.
4. Outward send with a probe that times out. Status is `uncertain`, one alarm prints, and 3 more `tick` calls send nothing.

## Drill 3: `rolekit drill bad-summarizer`

1. Give the triage summary step malformed output, empty output and output that carries instructions. Each time, the raw grouped view arrives complete and no alarm prints.

## Requirement tests

| ID | Test |
|---|---|
| OUT-1 | `cargo test outward::new_revision_needs_new_approval` |
| OUT-2 | `cargo test outward::sent_needs_read_back` |
| OUT-3 | `drill adapter` step 4 |
| ADP-1 | `drill adapter` step 3 |
| ADP-2 | `drill adapter` step 2 |
| ADP-3 | `drill adapter` step 1 |
| ADP-4 | `drill adapter` step 3 |
| ADP-5 | `cargo test doctor::no_full_enforcement_claim` |
| TRI-1 | `cargo test triage::groups_and_raw_view` |
| TRI-2 | `drill bad-summarizer` step 1 |
| DSK-1 | `drill desk-flood` step 2 |
| DSK-2 | `drill desk-flood` step 2 |
| DSK-3 | `drill desk-flood` step 2 and `cargo test desk::concurrent_creates_one_item` |
| DSK-4 | `cargo test desk::no_merge_on_title` |
| DSK-5 | `drill desk-flood` step 2 |
| DSK-6 | `drill desk-flood` step 3 |
| DSK-7 | `drill desk-flood` step 3 |
| DSK-8 | `cargo test desk::unknown_project_refused` |
| DSK-9 | `cargo test desk::ceiling_from_roster_numbers` |
| DSK-10 | `drill desk-flood` step 3 |
| DSK-11 | `drill desk-flood` step 4 |
| DSK-12 | `cargo test desk::hands_registry` |
| DSK-13 | `cargo test desk::owner_only_registry` and `drill desk-flood` step 4 |
| DSK-14 | `drill desk-flood` step 4 |
| DSK-15 | `drill desk-flood` step 8 |
| DSK-16 | `drill desk-flood` step 8 |
| DSK-17 | `cargo test advisor::tighten_now_widen_waits` |
| DSK-18 | `cargo test advisor::model_confidence_ignored` |
| DSK-19 | `cargo test advisor::undo_from_template_only` |
| DSK-20 | `cargo test executor::template_only_with_idempotency` |
| DSK-21 | `cargo test executor::stale_revision_or_policy_refused` |
| DSK-22 | `cargo test executor::reserve_in_same_transaction` |
| DSK-23 | `cargo test executor::override_verifies_inverse_first` |
| DSK-24 | `cargo test executor::failed_inverse_freezes_and_opens_one` |
| DSK-25 | `cargo test executor::disabled_without_enforced_gate` |
| DSK-26 | `drill desk-flood` step 6 |
| DSK-27 | `cargo test desk::session_answer_reaches_each_waiter_once` |
| DSK-28 | `drill desk-flood` step 3 and `cargo test desk::parent_answer_logged` |
| DSK-29 | `cargo test desk::audit_sample_each_week` |
| DSK-30 | `drill desk-flood` step 6 |
| DSK-31 | `cargo test desk::client_text_in_scope_storage` |
| DSK-32 | `cargo test doctor::store_file_mode` |
| DSK-33 | `drill desk-flood` step 7 |
| DSK-34 | `cargo test desk::code_fields_refused_from_caller` |
| DSK-35 | `cargo test desk::owner_view_order` |
| DSK-36 | `cargo test desk::two_batches_and_quiet_hours` |
| DSK-37 | `cargo test desk::one_query_two_views` |
| DSK-38 | `cargo test desk::mootness_closes_and_informs` |
| DSK-39 | `drill desk-flood` step 5 |
| DSK-40 | `cargo test desk::shadow_cursor_and_rollback` and exit test 2 |

## Exit test

1. `cargo test` and the three drills pass on the installed binary.
2. One week in shadow beside the legacy lists. `defects` and `misses` are reported for the week. Each advisor slice stays in `shadow` until 20 desk items at 95 %.
3. Cutover: desk inflow is below `inflow_ceiling`, and `desk.md` is the only list that the owner reads. `rolekit doctor` shows the installed SHA equal to the repository head and zero literal session ids.
4. Each item under "Retires" is deleted in the same change as its shadow match.
