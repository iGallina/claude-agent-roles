# Phase 3: Lifecycle and Cold-Start Rotation

Summary: Build code-driven rotation and archival (`C5`, `R6`) triggered by `rolekit tick` and operator commands. Replace separate rescue rotations with one serialized cold-start path from the ledger and role state file.

**Phase 3 puts every rotation and archive decision under `rolekit tick` and the operator.** No agent session holds a `rotate` or `archive` verb, and the closer never archives a live lease holder.

## Scope

| Area | Deliverable |
|---|---|
| `C5` lifecycle rules (`R6`) | `rolekit tick` evaluates roster rules: context budget exceeded, holder cannot take a turn, or ephemeral role report accepted. |
| Cold-start rotation (Decision 6) | Cold start from the ledger plus role state file is the only rotation path. A healthy old holder MAY attach one bounded note, and rotation MUST NOT wait for it. |
| Concurrency and authority (`P3`) | Store write lock serializes concurrent rotation attempts so only one new holder binds. Stale acknowledgements from retired generations exit non-zero. |
| Archive safety and detection | The closer MUST NEVER archive a live lease holder outside an explicit rotation or valid archive transition. List active child leases before archiving any parent. Detect vanished holders and out-of-band archives within one `tick` and raise one alarm. |
| Caller restriction (`R6`) | `rolekit rotate` and `rolekit archive` exit non-zero when called under a session identity. |

## What It Retires

Retire these items in the same change once the exit test passes (`R8`):

- `rotate.py` (`rotate-agent` skill becomes a thin wrapper, then delete it)
- Closer rule table (`paseo-closer.py` replaced by one lifecycle policy reading `leases`)
- `rotations.jsonl`

## Dependencies

- Phase 2 ([phase-2-ledger.md](phase-2-ledger.md)): `leases` with unique `role_key` and monotonic `generation`, `messages` ledger, `origin`, and `ack`.

## Acceptance Test Drill: `rolekit drill replace-holder`

Verbatim requirement from the plan:

> `rolekit drill replace-holder`: holder marked "cannot take a turn", two live children, one pending report. The next `tick` rotates with zero calls to the old holder. Two concurrent attempts leave one holder. A stale acknowledgement fails. Both children are listed. An out-of-band archive raises one alarm on the next `tick`. `rotate` and `archive` called with a session identity exit non-zero.

Drill steps executed offline on `ROLEKIT_HOME=$(mktemp -d)`, fake runner, and injected clock:

1. Setup degraded holder: bind role `pm+x` to holder `A` (`generation = 1`), bind two live child workers under `pm+x`, and enqueue one pending report for `pm+x`. Mark `A` as "cannot take a turn" in the fake runner's `inspect` and `observe` state.
2. Rotate cold via `tick`: run `rolekit tick`. Assert `pm+x` binds a new holder `B` (`generation = 2`), fake runner records zero `send` calls to `A`, and the pending report delivers to `B`.
3. Check concurrent lock safety: start two concurrent `rolekit rotate --role pm+x` operator calls against the same store. Assert exactly one active lease exists afterward and `generation` increments cleanly with zero duplicate holders.
4. Reject stale acknowledgement: call `rolekit ack` presenting holder `A` (`generation = 1`). Assert non-zero exit and unchanged message status.
5. Protect live lease holder and list children before archive: run closer check against an active healthy lease and assert zero archival. Then request `rolekit archive --role pm+x` as operator and assert output lists both live child leases before archive proceeds.
6. Detect out-of-band archive: delete a live holder directly inside the fake runner outside `rolekit`. Run `rolekit tick`. Assert exactly one alarm emits for the vanished holder.
7. Deny session callers: call `rolekit rotate` and `rolekit archive` under an agent session identity. Assert both exit non-zero and mutate no state.

## Exit Test

1. Offline build gate: `cargo test` and `rolekit drill replace-holder` pass on the installed release binary (`P11`).
2. Cold-start live drill (Decision 7): run a cold rotation of a live Project Manager in a sandbox workspace. Stop it mid-work, start cold from ledger and state file, and compare the next three decisions before changing any standing topology.
3. Retirement: delete `rotate.py`, the closer rule table, and `rotations.jsonl` in the same change.
