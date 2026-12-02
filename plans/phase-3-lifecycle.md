# Phase 3: Lifecycle, Cold-Start Rotation, and Presets

Summary: Build code-driven rotation and archival (`C5`) triggered by `kit tick` and operator commands. Replace separate rescue rotations with one serialized cold-start path and ship topology presets.

**Phase 3 puts every rotation and archive decision under `kit tick` and the operator.** No agent session holds a `rotate` or `archive` verb.

## Scope

| Area | Deliverable |
|---|---|
| `C5` lifecycle rules | `kit tick` evaluates roster rules: context budget exceeded, holder cannot take a turn, or ephemeral role report accepted. |
| Cold-start rotation (Decision 6) | Cold start from ledger plus state file is the only rotation path. A healthy old holder MAY attach one bounded note, and rotation MUST NOT wait for it. |
| Concurrency and authority (P3) | Store write lock serializes concurrent rotation attempts so only one new holder binds. Stale acknowledgements from retired generations exit non-zero. |
| Archive safety and detection | List active child leases before archiving any parent. Detect vanished holders and out-of-band archives within one `tick` and raise one alarm. |
| Caller restriction | `kit rotate` and `kit archive` exit non-zero when called under a session identity. |
| Topology presets (Decision 7) | Ship `presets/solo.json` (default: owner-facing role, Worker, Researcher) and `presets/six-roles.json` (full six-role chain). Keep private rosters outside this repository under `$XDG_CONFIG_HOME` or `$HOME/.config/`. |

## What It Retires

Retire these items in the same change once the exit test passes (Migration Step 5):

- `rotate.py` (`rotate-agent` skill becomes a thin wrapper, then delete it)
- Closer rule table (`paseo-closer.py` replaced by one lifecycle policy reading `leases`)
- `rotations.jsonl`

## Dependencies

- Phase 2 ([phase-2-ledger.md](phase-2-ledger.md)): `leases` with unique `role_key` and monotonic `generation`, `messages` ledger, and `ack`.

## Acceptance Test Drill: `kit drill replace-holder`

Verbatim requirement from the plan:

> `kit drill replace-holder`: holder marked "cannot take a turn", two live children, one pending report. The next `tick` rotates with zero calls to the old holder. Two concurrent attempts leave one holder. A stale acknowledgement fails. Both children are listed. An out-of-band archive raises one alarm on the next `tick`. `rotate` and `archive` called with a session identity exit non-zero.

Drill steps executed offline on `KIT_HOME=$(mktemp -d)`, fake runner, and injected clock:

1. **Setup degraded holder.** Bind role `pm+x` to holder `A` (`generation = 1`), bind two live child workers under `pm+x`, and enqueue one pending report for `pm+x`. Mark `A` as "cannot take a turn" in the fake runner's `inspect` and `observe` state.
2. **Rotate cold via `tick`.** Run `kit tick`. Assert `pm+x` binds a new holder `B` (`generation = 2`), fake runner records zero `send` calls to `A`, and the pending report delivers to `B`.
3. **Check concurrent lock safety.** Start two concurrent `kit rotate --role pm+x` operator calls against the same store. Assert exactly one active lease exists afterward and `generation` increments cleanly with zero duplicate holders.
4. **Reject stale acknowledgement.** Call `kit ack` presenting holder `A` (`generation = 1`). Assert non-zero exit and unchanged message status.
5. **List children before archive.** Request `kit archive --role pm+x` as operator. Assert output lists both live child leases before archive proceeds.
6. **Detect out-of-band archive.** Delete a live holder directly inside the fake runner outside `kit`. Run `kit tick`. Assert exactly one alarm emits for the vanished holder.
7. **Deny session callers.** Call `kit rotate` and `kit archive` under an agent session identity. Assert both exit non-zero and mutate no state.

## Exit Test

1. **Offline build gate:** `cargo test` and `kit drill replace-holder` pass on the installed release binary (P11).
2. **Cold-start live drill (Migration Step 5 and Decision 7):** Run a cold-rotation drill on one live Project Manager in a sandbox workspace. Stop it mid-work, start cold from ledger and state file, and compare the next three decisions before changing any standing topology.
3. **Retirement:** Delete `rotate.py`, the closer rule table, and `rotations.jsonl` in the same change.
