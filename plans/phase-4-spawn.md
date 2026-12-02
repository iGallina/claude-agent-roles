# Phase 4: Spawn Door, Admission Gates, and Guards

Summary: Build the spawn door (`C6`), the `pools` table, and the pure guard function (`C7`). Enforce all six `P7` admission checks before every spawn and wire harness hooks to block bare side-door spawns.

**Phase 4 closes every spawn side door behind one policy-checked admission gate.** Valid spawns stamp `role`, `spawned_by_role`, and `scope` labels on every created session.

## Scope

| Area | Deliverable |
|---|---|
| `C6` spawn door | `kit spawn --role <key>` enforces all six P7 gates: `may_spawn` edge, pool allowed for `scope`, provider option map, pool open, unattended permission preset, and work-in-progress limit. Records `spawned_by_role`, writes the fixed report line, and attaches labels `role`, `spawned_by_role`, and `scope`. |
| `pools` table | Tracks provider and account pools, scope allowances, `closed_until` UTC timestamp, and WIP limits. |
| `C7` guards | Pure function `kit check <verb> <args>` returning allow or deny with the valid kit command. Includes the isolation guard (P9), pre-push leak scan gate, and harness hook wiring to block bare `create_agent` or direct runner calls. |
| Closed-pool drill | `drills/closed-pool` verifies that a closed pool prints `closed until T` and never shifts work to a disallowed provider. |

## What It Retires

Retire these items in the same change once the exit test passes (Migration Step 6):

- `profile-run` (kept as a shim during shadow, then deleted)
- Legacy side-door spawn allowance (closed by owner gate)

## Dependencies

- Phase 3 ([phase-3-lifecycle.md](phase-3-lifecycle.md)): `leases`, `roster`, lifecycle labels, and `tick`.

## Acceptance Test Drill: `kit drill spawn-gates`

Verbatim requirement from the plan:

> `kit drill spawn-gates`: exit 2 for a worker that spawns a worker, a client A role on a client B pool, a pool closed until T (T is printed), a provider-B spec that carries provider-A options, and a missing unattended preset. Exit 0 with labels `role`, `spawned_by_role`, `scope` on a valid spawn.

Drill steps executed offline on `KIT_HOME=$(mktemp -d)`, fake runner, and injected clock:

1. **Deny unauthorized edge (`may_spawn`).** Call `kit spawn --role worker+b` under caller `worker+a`. Assert exit code `2` and zero adapter `spawn` calls.
2. **Deny cross-scope pool.** Call `kit spawn --role worker+a` (`scope = client-a`) targeting a pool restricted to `client-b`. Assert exit code `2` and zero adapter `spawn` calls.
3. **Deny closed pool with timestamp.** Mark the target pool closed until UTC timestamp `T`. Call `kit spawn` against that pool. Assert exit code `2` and stderr/stdout prints `T`.
4. **Deny mismatched provider options.** Attempt to spawn a provider-B role spec containing provider-A option flags. Assert exit code `2` and zero adapter `spawn` calls.
5. **Deny missing unattended preset.** Attempt to spawn an unattended role whose spec omits the unattended permission preset. Assert exit code `2` and zero adapter `spawn` calls.
6. **Deny WIP overflow.** Fill the role's work-in-progress limit and attempt one additional spawn. Assert exit code `2`.
7. **Allow valid spawn with labels.** Call `kit spawn --role worker+ok` from an authorized parent on an open, in-scope pool with valid options and preset. Assert exit code `0`, fixed report line written, and fake runner session carries exact labels `role`, `spawned_by_role`, and `scope`.

## Exit Test

1. **Offline build gate:** `cargo test`, `kit drill spawn-gates`, and `drills/closed-pool` pass on the installed release binary (P11).
2. **Live verification (Migration Step 6):** Harness hook denies bare `create_agent` calls with the valid `kit spawn` command. `kit doctor` finds zero live sessions missing `spawned_by_role`.
3. **Retirement:** Delete `profile-run` and delete the legacy side-door allowance in the same change.
