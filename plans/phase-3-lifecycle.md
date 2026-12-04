# Phase 3: lifecycle and cold rotation

Summary: Phase 3 puts each rotation and each archive under `rolekit tick` and the operator. One cold-start path from the ledger and the role state file replaces each rescue rotation.

**After Phase 3, no session rotates or archives a role, and a holder that cannot take a turn is replaced with zero calls to it.** Each test and each drill runs offline: `ROLEKIT_HOME` from `rolekit init --sandbox`, the `fake` adapter, an injected clock, no network. Names and requirement IDs come from [SPEC.md](../SPEC.md). Where this file and `SPEC.md` differ on a name or a requirement, `SPEC.md` wins.

## Scope

| Area | Deliverable |
|---|---|
| Lifecycle (C5) | `tick` applies the roster thresholds: context budget passed, holder cannot take a turn, report of an ephemeral role accepted. |
| Cold start | `LIF-2` and `LIF-3`. |
| Authority | `LIF-1`, `LIF-4`, and the stale-generation refusal of `LSE-3`. |
| Archive safety | `LIF-5`, `LIF-6`, `LIF-7`. |

## Retires

In the same change, after the exit test passes: the legacy rotation script (the rotation skill becomes a thin wrapper first), the closer rule table, and `rotations.jsonl`.

## Dependencies

- Phase 2: `leases`, `messages`, origin, `ack`.

## Drill: `rolekit drill replace-holder`

The plan requires: a holder marked "cannot take a turn", two live children, one pending report. The next `tick` rotates with zero calls to the old holder. Two concurrent attempts leave one holder. A stale acknowledgement fails. Both children are listed. An archive outside `rolekit` raises one alarm on the next `tick`. `rotate` and `archive` with a session identity exit non-zero.

1. Bind `pm+x` to session A (generation 1). Bind two child workers. Enqueue one report for `pm+x`. Mark A as "cannot take a turn" in the `fake` adapter.
2. Run `rolekit tick`. `pm+x` has holder B at generation 2. The `fake` adapter shows zero `send` calls to A. The report is delivered to B.
3. Start two `rolekit rotate --role pm+x` operator calls at the same time. Afterward exactly one `active` lease exists for `pm+x`.
4. Run `rolekit ack` as A (generation 1). Exit code is `2` and the row status does not change.
5. Run the closer against a healthy `active` lease. It archives nothing. Then run `rolekit archive --role pm+x` as operator. The output lists both child leases before the archive.
6. Delete a holder session inside the `fake` adapter, outside `rolekit`. Run `rolekit tick` two times. The lease is `vacant` and exactly one alarm printed.
7. Run `rolekit rotate` and `rolekit archive` with `ROLEKIT_SESSION` set. Both exit `2` and change no state.

## Requirement tests

| ID | Test |
|---|---|
| LIF-1 | `drill replace-holder` step 7 |
| LIF-2 | `drill replace-holder` step 2 |
| LIF-3 | `cargo test lifecycle::note_never_delays_rotation` |
| LIF-4 | `drill replace-holder` step 3 |
| LIF-5 | `drill replace-holder` step 5 |
| LIF-6 | `drill replace-holder` step 5 |
| LIF-7 | `drill replace-holder` step 6 |
| LIF-8 | `cargo test lifecycle::thresholds_and_done_when` |

## Exit test

1. `cargo test` and `rolekit drill replace-holder` pass on the installed binary.
2. Do a cold rotation of a live Project Manager in a sandbox workspace. Stop it during work. Start cold from the ledger and the state file. Compare its next three decisions with the decisions of the old holder.
3. The three items under "Retires" are deleted in the same change.
