# Phase 5: Owner Desk, Adapters, Doctor, and Triage Grouping

Summary: Ship the Owner Desk (`rolekit desk`, built last in shadow beside legacy lists), the Paseo and plain-CLI adapters (`C13`), `rolekit doctor` and `rolekit status` (`C8`), code-owned triage grouping (`C11`), and outward receipt checks (`C12`).

**Phase 5 connects `rolekit` to live harnesses, moves triage grouping to code, and introduces the Owner Desk as the sole controlled path to the human owner.** Build the Owner Desk module last within this phase, because the desk council may still refine its details before implementation starts.

## Scope

| Area | Deliverable |
|---|---|
| `C13` adapters | Implement `adapters/paseo/` (CLI calls, labels, events, pinned runner version) and `adapters/cli/` (plain-CLI adapter for harnesses with no daemon). Support `--fixture paseo` offline replay with no daemon. |
| `C8` `doctor`, `status`, `apply` | Compare installed binary git SHA against repo HEAD (`P11`). List literal session ids, leases with no live holder, sessions with no lease, per-verb capability levels (`enforced`, `detected`, `open`), and Owner Desk metrics (`reached_owner_7d`, `closed_by_owner_7d`, count, oldest age, defects, misses). |
| `C11` triage grouping | Code selects, groups by task, role, and kind, suppresses closed items, and routes (Decision 8). Raw view stays always available. Optional small-model summary text runs per group and falls back to raw view on bad output. |
| `C12` outward receipt check | Channel probe reads back permalink or message id before marking an outward row `sent`. Missing read-back holds the row as `uncertain` and never replays automatically (`P4`). |
| Owner Desk (`rolekit desk`, build last) | Separate module and drills in shadow beside legacy lists with cursor and rollback. Implements every requirement in `SPEC.md` Section 11: typed executor, admission and dedupe key, caps and spawn throttle, inflow ceiling (`3/day / 0.30 = 10/day` start), code-checkable `hands` / `his-by-nature` filter, `defects` and `misses` counters, advisor shadow promotion (20 tickets at >= 95% agreement, auto-revert on > 5% overrides in last 20 or 2 in a row), ticket fields, `latest_safe_answer_at` ordering, generated `desk.md`, chat-door check, silent under-escalation audit, and client boundary enforcement. |

## Owner Desk Notice (Build Last)

Owner Desk builds last inside Phase 5. The desk council may still change thresholds, ticket fields, or projection details before implementation starts. Every Owner Desk list runs in shadow beside today's lists with a cursor and rollback plan, and each legacy list retires only after its shadow counts match.

## What It Retires

Retire each item in the same change only after its shadow counts match (`R8`):

- `blocked.json`
- Legacy hand-maintained owner-decisions file (replaced by generated `desk.md`)
- `later.json`
- `staging.jsonl`
- `decisions-check.py`
- Sub-Triage owner path (`clusters.json` gate and `sub_triage.py` grouping logic, keeping any optional small-model session text-only)

## Dependencies

- Phases 1 through 4 ([phase-1-monitor.md](phase-1-monitor.md), [phase-2-ledger.md](phase-2-ledger.md), [phase-3-lifecycle.md](phase-3-lifecycle.md), [phase-4-spawn.md](phase-4-spawn.md)).
- Final desk council confirmation before implementing the Owner Desk module.
- Owner gate for any change to the Decisions UI plugin or widening any advisor rule.

## Acceptance Test Drills

### Drill 1: `rolekit drill desk-flood`

Verbatim requirement from the plan:

> `rolekit drill desk-flood` (1 000 creates from 20 roles stay within caps; every refusal logged)

Drill steps executed offline on `ROLEKIT_HOME=$(mktemp -d)`, fake runner, and injected clock:

1. Flood admission and caps: drive 1 000 `rolekit desk create` requests across 20 distinct roles (mixing valid `origin_order_id` items, unrequested items, duplicate dedupe keys, closed-key re-asks within 7 days, and unauthorized creator roles).
2. Assert cap enforcement and logging: assert open owner-desk items stay strictly within per-role, per-project, burst, and inflow-ceiling caps, overflow triggers the spawn throttle without hiding or dropping valid items, and every refusal writes an `events` row.
3. Assert filter, counters, and expiry safety: submit items lacking `hands` or `his-by-nature` evidence and verify filter rejection and `defects`/`misses` accounting. Advance clock past expiry and assert items involving money or an external due date never expire.
4. Assert chat-door and silent under-escalation controls: trigger a question addressed to the owner outside the desk and assert the turn-end check converts or refuses it. Simulate a role whose escalation rate drops sharply below baseline and assert one audit alarm fires.
5. Assert client boundary: populate scoped items for `client-a` and `client-b`. Read all desk views and `desk.md` projections as a `client-b` reader and assert zero `client-a` text appears.
6. Assert advisor shadow gate: feed 19 matching tickets and assert the slice stays in `shadow`. Feed the 20th match (>= 95% agreement) to qualify for promotion, then trigger 2 consecutive overrides and assert automatic revert to `shadow`.

### Drill 2: `rolekit drill adapter --fixture paseo`

Verbatim requirement from the plan:

> `rolekit drill adapter --fixture paseo` replays recorded runner observations (turn failure, manual archive, permission prompt, unsupported model) with no daemon and never wakes the retired holder. The conformance suite passes on `fake` and plain-CLI. On a sandbox home `rolekit doctor` lists zero literal session ids and prints each verb as enforced, detected or open.

Drill steps executed offline on `ROLEKIT_HOME=$(mktemp -d)`:

1. Replay Paseo fixture with no daemon: run `rolekit drill adapter --fixture paseo` feeding recorded observations for turn failure, manual archive, pending permission prompt (past N minutes -> `BLOCKED` row with exact call), and unsupported model. Assert every observation triggers its specified state transition and never wakes a retired holder.
2. Run adapter conformance suite: execute the `C1` conformance suite against `adapters/fake/` and `adapters/cli/` (plain-CLI). Assert all six runner interface calls pass on both adapters.
3. Check `rolekit doctor` on sandbox home: run `rolekit doctor` against the sandbox `$ROLEKIT_HOME`. Assert output reports zero literal session ids, matching embedded binary git SHA, and prints `enforced`, `detected`, or `open` for every controlled verb (`spawn`, `send`, `report`, `rotate`, `archive`, `gate`).
4. Run `rolekit drill bad-summarizer`: feed malformed, empty, and adversarial output from the optional summary model into `C11`. Assert the raw grouped digest arrives intact and emits zero alarm storms.
5. Check outward `uncertain` safety (`C12`): simulate a channel send whose read-back probe times out. Assert status becomes `uncertain`, one alarm emits, and subsequent `tick` runs perform zero automatic replays.

## Exit Test

1. Offline build gate: `cargo test`, `rolekit drill desk-flood`, `rolekit drill adapter --fixture paseo`, conformance suite (`fake` and plain-CLI), `rolekit drill bad-summarizer`, and the `client-b` reader boundary drill pass on the installed release binary (`P11`).
2. Shadow soak (1 week): run Owner Desk in shadow beside legacy lists. Report weekly `defects` and `misses`. Keep every advisor slice in `shadow` until 20 tickets at >= 95% agreement.
3. Live cutover: desk inflow stays under ceiling, `desk.md` is the only list the owner reads, and `rolekit doctor` reports matching installed SHA and zero literal session ids.
4. Retirement: delete `blocked.json`, the legacy hand-maintained owner-decisions file, `later.json`, `staging.jsonl`, `decisions-check.py`, and the Sub-Triage owner path in the same change once each shadow match completes.
