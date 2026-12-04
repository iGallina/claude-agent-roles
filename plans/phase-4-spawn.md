# Phase 4: spawn admission, guards and permission presets

Summary: Phase 4 builds `rolekit spawn` with its six checks, the `pools` table, the pure guard `rolekit check`, and one permission preset for each role from the door table.

**After Phase 4, each spawn passes through one admission path, and a `two-way` command raises no permission prompt.** Each test and each drill runs offline: `ROLEKIT_HOME` from `rolekit init --sandbox`, the `fake` adapter, an injected clock, no network. Names and requirement IDs come from [SPEC.md](../SPEC.md). Where this file and `SPEC.md` differ on a name or a requirement, `SPEC.md` wins.

## Scope

| Area | Deliverable |
|---|---|
| Spawn admission (C6) | `SPN-1` to `SPN-8`. |
| `pools` | Provider and account pools, allowed scopes, `closed_until`, work-in-progress limit. |
| Guards (C7) | `rolekit check <verb> <args>`, the push guard with the leak scan, and the harness hook that denies a bare session-create call. |
| Permission presets | `PRE-1` and `PRE-2`. The presets are an owner gate. |

## Retires

In the same change, after the exit test passes: the legacy spawn shim (in shadow first), the bare `create_agent` path, and the legacy temporary spawn allowances (owner gate).

## Dependencies

- Phase 3: `leases`, `roster`, lifecycle, `tick`.
- The owner approves the generated presets and the end of the legacy allowances.

## Drill 1: `rolekit drill spawn-gates`

The plan requires exit 2 for five cases, and exit 0 with the labels `role`, `spawned_by_role`, `scope` on a valid spawn:

- a worker that spawns a worker
- a client A role on a client B pool
- a pool closed until T (the output has T)
- a provider-B spec that carries provider-A options
- an absent unattended preset

1. As `worker+a`, run `rolekit spawn --role worker+b`. Exit code is `2`. The `fake` adapter shows zero `spawn` calls.
2. Run a spawn of a role with `scope` = `client-a` on a pool that allows only `client-b`. Exit code is `2`.
3. Close the pool until time `T`. Run a spawn on it. Exit code is `2` and stdout has `closed until <T>`.
4. Run a spawn of a provider-B role spec that has a provider-A option. Exit code is `2`.
5. Run a spawn of an unattended role with no permission preset. Exit code is `2`.
6. Fill the work-in-progress limit of the pool. Run one more spawn. Exit code is `2`.
7. Run a valid spawn of `worker+ok`. Exit code is `0`. The brief has the fixed report line and the origin of the parent row. The session has the labels `role`, `spawned_by_role` and `scope`.

## Drill 2: `rolekit drill closed-pool`

1. Close the only pool that the roster allows for a role. Keep a second provider open that the roster does not allow.
2. Run the spawn. Exit code is `2`, stdout has `closed until <T>`, and the `fake` adapter shows zero `spawn` calls on the second provider.

## Requirement tests

| ID | Test |
|---|---|
| SPN-1 | `drill spawn-gates` step 1 |
| SPN-2 | `drill spawn-gates` step 2 |
| SPN-3 | `drill spawn-gates` step 4 |
| SPN-4 | `drill spawn-gates` step 3 and `drill closed-pool` step 2 |
| SPN-5 | `drill spawn-gates` step 5 |
| SPN-6 | `drill spawn-gates` step 6 |
| SPN-7 | `drill spawn-gates` step 7 |
| SPN-8 | `cargo test spawn::role_outside_may_spawn_refused` |
| PRE-1 | `cargo test preset::generated_from_door_table` |
| PRE-2 | `cargo test preset::old_prompt_gives_one_blocked_row` |
| GRD-1 | `cargo test guard::check_is_pure` |
| GRD-2 | `cargo test guard::one_way_command_denied_and_waits` |
| GRD-3 | `cargo test guard::hook_denies_bare_create` and exit test 2 |
| GRD-4 | `cargo test guard::push_runs_leak_scan` |

## Exit test

1. `cargo test`, `rolekit drill spawn-gates` and `rolekit drill closed-pool` pass on the installed binary.
2. Live: the harness hook denies a bare `create_agent` call and prints the valid `rolekit spawn` command. No live session is without `spawned_by_role`.
3. Live: one unattended builder night with 0 permission prompts for `two-way` commands.
4. The three items under "Retires" are deleted in the same change.
