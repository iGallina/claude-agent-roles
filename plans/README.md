# rolekit build plans

Summary: Six phases build `rolekit`, from the monitor (Phase 1) to the release and the clean-machine test (Phase 6). This file is the single source for what each phase ships, retires and proves. Each plan file names one test for each requirement of its phase in [SPEC.md](../SPEC.md).

**Each phase ships working code, passes its drills offline, and retires the mechanism that it replaces in the same change.** Phase 0 is outside this repository. It lands pending fixes in the existing operator tools. It also changes rule text: the top role settles `two-way` items, and each brief quotes the owner verbatim.

## Phase table

| Phase | Plan | Ships | Retires in the same change | Exit test |
|---|---|---|---|---|
| 0 | outside this repository | Pending fixes in the existing operator tools (closer rule, reader health, assistant fix, labels parser) in the operator's pre-existing scripts and the rule text of the top role | The compatibility shim for the pre-existing home folder | Each fix observed live: one real run for each. |
| 1 | [phase-1-monitor.md](phase-1-monitor.md) | `SPEC.md`, `plans/phase-*.md`, a fresh `crates/rolekit` from the seed crate, the `fake` adapter, the sandbox guard, the monitor (C3). Readers and CI billing call `beat`. | The pre-existing reader monitor script, reader-to-Account-Manager wakes, the supervisor session ids in its watch list | `rolekit drill blind-reader`. 7 days live: each outage alarms once. |
| 2 | [phase-2-ledger.md](phase-2-ledger.md) | Leases and ledger (C2, C4) with role keys, `report`, `ask`, `answer`, `escalate`, the door classifier with `PROCEED` and `WAIT <key>`, the door table, the origin | The JSONL queue for each session id, the legacy inbox script (shadow first), hard-coded session ids in briefs and scripts | `rolekit drill lost-reply`. `rolekit drill door-replay` (the 3 audited cases): `two-way` gives `PROCEED` with 0 owner touches, a deploy gives `WAIT`, one approval reaches the worker. |
| 3 | [phase-3-lifecycle.md](phase-3-lifecycle.md) | Lifecycle (C5) | The legacy rotation script, the closer rule table, the rotation log | `rolekit drill replace-holder`. A cold rotation of a live Project Manager in a sandbox. |
| 4 | [phase-4-spawn.md](phase-4-spawn.md) | Spawn admission and guards (C6, C7). One permission preset for each role from the door table (owner gate). | The legacy spawn shim, the bare `create_agent` path, the legacy temporary spawn allowances | `rolekit drill spawn-gates`. One unattended builder night with 0 prompts for `two-way` commands. |
| 5 | [phase-5-desk-adapter.md](phase-5-desk-adapter.md) | The `paseo` and `cli` adapters, `doctor` and `status` (C13, C8). Triage grouping (C11). The outward receipt check (C12). Last: the Owner Desk in shadow beside the legacy lists, with a cursor and a rollback. | The legacy blocked list, the legacy hand-kept owner-decisions file, the legacy later list, the legacy staging file, the legacy decision-list checker script, the triage-session owner path. Each one only after its shadow counts match. | `rolekit drill desk-flood`: 1 000 creates from 20 roles stay inside the caps, and each refusal is logged. One week in shadow with `defects` and `misses` reported. Each advisor slice stays in `shadow` until 20 desk items at 95 %. |
| 6 | [phase-6-release.md](phase-6-release.md) | Docs (C14): runbook, adapter guide, limits, anonymized catalog. `presets/solo.json` as the default. Release binaries. The second-adopter test from a clean machine. | Nothing | A stranger runs each drill from the README with no account and no model. |

Phases build in order. Phase N depends on Phase N − 1. The Owner Desk is the last item of Phase 5.

## Delivery steps for each phase

1. Open one issue that links the plan file.
2. Build test-first in a clean worktree, offline, on a sandbox `ROLEKIT_HOME` with the `fake` adapter and an injected clock.
3. The verifier runs the drills of the phase first, on the exact head commit.
4. Run `python3 scripts/leak_scan.py` and `python3 -m unittest discover -s tests` before each push.
5. Merge, install the binary, and pass one drill on the installed copy. Only then is the phase done.

## Owner gates

Only these items of the build need an owner decision. A reviewer approval on the exact head settles each other item.

- The Phase 0 rule text.
- The permission presets of Phase 4, and the end of the legacy temporary spawn allowances.
- Each rule that lets an advisor answer more (`DSK-17`).
- Each change to the decisions UI.
- Each release that is published.

## Verification from end to end

1. `cargo test` and each drill pass on a clean checkout, offline.
2. Live, after Phase 2, for 7 days: 0 sends to a `retired` session, `hops_per_ask` at most 2 for `one-way` asks, and `two_way_reached_owner` = 0.
3. Live, after Phase 5: desk inflow stays below `inflow_ceiling`, `defects` and `misses` are published each week, and `desk.md` is the only list that the owner reads.
4. The leak scan passes on each push. The `client-b` reader finds no `client-a` text (`DSK-33`).

## Component map

| Component | `SPEC.md` section | Phase |
|---|---|---|
| C1 specification and conformance suite | all | 1 |
| C2 store | 4, 8 | 1 (`monitors`, `events`), 2 (`roster`, `leases`, `messages`), 4 (`pools`) |
| C3 monitor | 10 | 1 |
| C4 ledger, with the door classifier and the origin | 5, 6, 7, 9 | 2 |
| C5 lifecycle | 8 | 3 |
| C6 spawn admission, C7 guards | 11 | 4 |
| C8 `doctor` and `status`, C13 adapters | 13 | 5 (`fake` in 1) |
| C9 drills | each plan file | each phase |
| C11 triage, C12 outward receipt | 13, 9 | 5 |
| Owner Desk | 12 | 5, last |
| C10 prompt generation, C14 docs | 14 | 6 |

## Approved decisions

The owner approved these decisions. A change to a row needs an owner decision.

| # | Decision |
|---|---|
| 1 | One Rust binary with SQLite compiled in. The seed code enters as a fresh import with no git history. |
| 2 | This public MIT repository is the home. "Claude only" becomes one preset. |
| 3 | One SQLite file for each machine, with `scope` on each row. Payloads stay in files. |
| 4 | A session calls verbs with no receiver. The operator keeps `send --to-role`. |
| 5 | A row for a role with no holder waits in the queue of that role, with one alarm that has no payload. |
| 6 | Only `tick` and the operator rotate. Cold start is the only path. |
| 7 | The kit fixes no topology. `presets/solo.json` is the default. Six roles are the second preset. |
| 8 | Code selects, groups, closes and routes in triage. Summary text is optional. |
| 9 | Hooks deny, `tick` detects, and each adapter declares its level for each verb. |
| 10 | At the owner limit, code refuses new spawns. Code never hides or drops a desk item. |
| 11 | Pending fixes in existing tools come first (Phase 0, outside this repository). |
| 12 | The monitor is the first build phase, with the fake adapter and the sandbox guard. |
