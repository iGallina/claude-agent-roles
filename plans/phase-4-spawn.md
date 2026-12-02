# Phase 4: Spawn Door, Guards, and Role Permission Presets

Summary: Build the spawn door (`C6`, `R7`), the `pools` table, the pure guard function (`C7`), and role permission presets generated from the door table. Close every spawn side door and stop interactive harness permission prompts for two-way commands.

**Phase 4 enforces every spawn admission gate and generates unattended role permission presets from the closed door table.** Valid spawns stamp `role`, `spawned_by_role`, and `scope` labels on every created session.

## Scope

| Area | Deliverable |
|---|---|
| `C6` spawn door (`R7`, `P7`) | `rolekit spawn --role <key>` enforces all six gates: `may_spawn` edge (which also enforces depth limit), pool allowed for `scope`, provider-model option map, pool open state, unattended permission preset, and work-in-progress (WIP) limit. Records `spawned_by_role`, copies `origin` verbatim (`R4`), writes the fixed report line, and attaches labels `role`, `spawned_by_role`, and `scope`. |
| `pools` table | Tracks provider and account pools, scope allowances, `closed_until` UTC timestamp, and WIP limits. |
| `C7` guards | Pure function `rolekit check <verb> <args>` returning allow or deny with the valid `rolekit` command. Includes the isolation guard (`P9`), pre-push leak scan gate, and harness hook wiring to block bare `create_agent` or direct runner calls. |
| Permission presets per role (owner config gate) | Generate per-role unattended permission presets from the `SPEC.md` Section 7.3 closed door table (`R8`) so two-way commands (such as worktree git writes and read-only memory queries) never raise interactive prompts. Open prompts past `N` minutes emit one `BLOCKED` row with the exact call. |
| Closed-pool drill | `drills/closed-pool` verifies that a closed pool prints `closed until T` and never shifts work to a disallowed provider. |

## What It Retires

Retire these items in the same change once the exit test passes (`R8`):

- `profile-run` (kept as a shim during shadow, then deleted)
- Bare `create_agent` side door
- Legacy temporary side-door spawn allowances (closed by owner gate)

## Dependencies

- Phase 3 ([phase-3-lifecycle.md](phase-3-lifecycle.md)): `leases`, `roster`, lifecycle labels, and `tick`.
- Owner config gate approval for generated per-role permission presets and ending legacy temporary spawn allowances.

## Acceptance Test Drill: `rolekit drill spawn-gates`

Verbatim requirement from the plan:

> `rolekit drill spawn-gates`: exit 2 for a worker that spawns a worker, a client A role on a client B pool, a pool closed until T (T is printed), a provider-B spec that carries provider-A options, and a missing unattended preset. Exit 0 with labels `role`, `spawned_by_role`, `scope` on a valid spawn.

Drill steps executed offline on `ROLEKIT_HOME=$(mktemp -d)`, fake runner, and injected clock:

1. Deny unauthorized edge (`may_spawn` and depth limit): call `rolekit spawn --role worker+b` under caller `worker+a`. Assert exit code `2` and zero adapter `spawn` calls.
2. Deny cross-scope pool: call `rolekit spawn --role worker+a` (`scope = client-a`) targeting a pool restricted to `client-b`. Assert exit code `2` and zero adapter `spawn` calls.
3. Deny closed pool with timestamp: mark the target pool closed until UTC timestamp `T` and call `rolekit spawn` against that pool. Assert exit code `2` and output prints `T`.
4. Deny mismatched provider options: attempt to spawn a provider-B role spec containing provider-A option flags. Assert exit code `2` and zero adapter `spawn` calls.
5. Deny missing unattended preset: attempt to spawn an unattended role whose spec omits the unattended permission preset. Assert exit code `2` and zero adapter `spawn` calls.
6. Deny WIP overflow: fill the role's WIP limit and attempt one additional spawn. Assert exit code `2`.
7. Allow valid spawn with labels: call `rolekit spawn --role worker+ok` from an authorized parent on an open, in-scope pool with valid options and preset. Assert exit code `0`, fixed report line written, and fake runner session carries exact labels `role`, `spawned_by_role`, and `scope`.

## Exit Test

1. Offline build gate: `cargo test`, `rolekit drill spawn-gates`, and `drills/closed-pool` pass on the installed release binary (`P11`).
2. Live verification: harness hook denies bare `create_agent` calls with the valid `rolekit spawn` command. `rolekit doctor` finds zero live sessions missing `spawned_by_role`.
3. Live unattended builder night: run one unattended builder night with 0 permission prompts for two-way commands.
4. Retirement: delete `profile-run`, the bare `create_agent` side door, and legacy temporary spawn allowances in the same change.
