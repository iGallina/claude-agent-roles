# Phase 5: Adapters, Doctor, Triage, Receipt Checks, and Owner Queue

Summary: Ship the `paseo` and plain-CLI adapters (`C13`), `kit doctor` and `kit status` (`C8`), code-owned triage grouping (`C11`), outward receipt checks (`C12`), generated prompts and docs (`C10`, `C14`), and the owner-queue throttle (built last).

**Phase 5 connects the portable core to live harnesses and exposes every remaining limit honestly through `kit doctor`.**

## Scope

| Area | Deliverable |
|---|---|
| `C13` adapters | Implement `adapters/paseo/` (CLI calls, labels, events, pinned runner version) and `adapters/cli/` (plain-CLI adapter for harnesses with no daemon). Support `--fixture paseo` offline replay with no daemon. |
| `C8` `doctor`, `status`, `apply` | Compare installed binary git SHA against repo HEAD (P11). List literal session ids, leases with no live holder, sessions with no lease, per-verb capability levels (`enforced`, `detected`, `open`), and owner-queue count and oldest age. |
| `C11` triage grouping | Code selects, groups by task, role, and kind, suppresses closed items, and routes (Decision 8). Raw view stays always available. Optional small-model summary text runs per group and falls back to raw view on bad output. |
| `C12` outward receipt check | Channel probe reads back permalink or message id before marking an outward row `sent`. Missing read-back holds the row as `uncertain` and never replays automatically (P4). |
| `C10` and `C14` docs and generation | Generate `PROTOCOL.md` and role prompts from `roster.json` and spec data (P10). Delete prose rules once code enforces them. Ship `docs/runbook.md`, `docs/adapter-guide.md`, `docs/limits.md`, and anonymized `docs/failure-catalog.md`. |
| Owner queue (Decision 10) | **Build last: the owner-ticket review may change it.** See dedicated section below. |

## Owner Queue (Build Last: The Owner-Ticket Review May Change It)

Build this feature last inside Phase 5 because the owner-ticket review may change its thresholds or shape.

| Rule | Normative behavior |
|---|---|
| Limit action | When open owner items reach the owner-set limit, `kit spawn` throttles new spawns (Decision 10). |
| Never refuse an item | Incoming gates and top-role escalations MUST ALWAYS enqueue. Refusing an item hides work and breaks P5. |
| Duplicate protection | The queue rejects duplicate open questions by key rather than creating noise. |
| Visibility | `kit status` and `kit doctor` print current owner-queue count, overdue count, oldest item age, and 7-day trend. |

## What It Retires

Retire these items in the same change once the exit test passes (Migration Step 7):

- `clusters.json` gate
- Legacy triage store (`sub_triage.py` grouping logic. Any optional small-model session remains text-only)
- Hand-written prose rules replaced by code and `scripts/build.py` (once `kit build` replaces it)

## Dependencies

- Phases 1 through 4 ([phase-1-monitor.md](phase-1-monitor.md), [phase-2-ledger.md](phase-2-ledger.md), [phase-3-lifecycle.md](phase-3-lifecycle.md), [phase-4-spawn.md](phase-4-spawn.md)).
- Owner-ticket review outcome before implementing the owner-queue throttle section.

## Acceptance Test Drill: `kit drill adapter --fixture paseo`

Verbatim requirement from the plan:

> `kit drill adapter --fixture paseo` replays recorded runner observations (turn failure, manual archive, permission prompt, unsupported model) with no daemon and never wakes the retired holder. The conformance suite passes on `fake` and plain-CLI. On a sandbox home `kit doctor` lists zero literal session ids and prints each verb as enforced, detected or open.

Drill steps executed offline on `KIT_HOME=$(mktemp -d)`:

1. **Replay Paseo fixture with no daemon.** Run `kit drill adapter --fixture paseo` feeding recorded observations for turn failure, manual archive, pending permission prompt (past N minutes -> `BLOCKED` row with exact call), and unsupported model. Assert every observation triggers its specified state transition and never wakes a retired holder.
2. **Run adapter conformance suite.** Execute the `C1` conformance suite against `adapters/fake/` and `adapters/cli/` (plain-CLI). Assert all six runner interface calls pass on both adapters.
3. **Check `kit doctor` on sandbox home.** Run `kit doctor` against the sandbox `$KIT_HOME`. Assert output reports zero literal session ids, matching embedded binary git SHA, and prints `enforced`, `detected`, or `open` for every controlled verb (`spawn`, `send`, `report`, `rotate`, `archive`, `gate`).
4. **Run `kit drill bad-summarizer` (Migration Step 7).** Feed malformed, empty, and adversarial output from the optional summary model into `C11`. Assert the raw grouped digest arrives intact and emits zero alarm storms.
5. **Check outward `uncertain` safety (`C12`).** Simulate a channel send whose read-back probe times out. Assert status becomes `uncertain`, one alarm emits, and subsequent `tick` runs perform zero automatic replays.

## Exit Test

1. **Offline build gate:** `cargo test`, `kit drill adapter --fixture paseo`, conformance suite (`fake` and plain-CLI), `kit drill bad-summarizer`, and `kit doctor` pass on the installed release binary (P11).
2. **Live migration (Migration Step 7):** Raw digest arrives cleanly under `C11` with zero alarm storms. `kit doctor` reports matching installed SHA and zero literal session ids.
3. **Retirement:** Delete the `clusters.json` gate and legacy triage store in the same change.
