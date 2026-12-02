# Phase 1: Monitor, Spec Skeleton, Fake Runner, and Isolation Guard

Summary: Build the `rolekit` Rust CLI skeleton (`crates/rolekit/`), the liveness monitor (`C3`, `R5`), the offline fake runner, and the sandbox isolation guard (`P9`). Ship this phase first to close silent reader failures with zero internal kit dependencies.

**Phase 1 delivers the standalone `rolekit` binary foundation and the `beat`/`tick` monitor.** Every test and drill runs offline on a temporary `$ROLEKIT_HOME`, a fake runner, and an injected clock.

## Scope

| Area | Deliverable |
|---|---|
| Repo and `C1` skeleton | `SPEC.md`, `plans/phase-*.md`, and a fresh `crates/rolekit/` crate imported without git history from the private seed. Run `python3 scripts/leak_scan.py` before the first push. Embed the build git SHA (`P11`) and implement the `SPEC.md` Section 3 role-key parser (`R1`). |
| `C3` monitor (`R5`) | Local SQLite store bootstrap (`monitors`, `events` tables with `scope`), `beat` and `tick` commands, states `ok`, `late`, `failing`, `needs-hands`, episode deduplication, repeat counters, `recovered` output with cursor/proof, and post-upgrade canary reads. Readers and CI billing each emit one `rolekit beat` line. |
| Fake runner | `adapters/fake/` implementing all six runner interface calls (`spawn`, `send`, `list`, `inspect`, `archive`, `observe`) in memory for offline drills with zero model wakes and zero accounts. |
| Isolation guard (`P9`) | Every command refuses to run and exits non-zero when `$ROLEKIT_HOME` is unset. Tests and drills refuse to run without a sandbox `$ROLEKIT_HOME` and the fake runner. |

## Commands

| Command | Purpose |
|---|---|
| `rolekit init` | Creates the SQLite database under `$ROLEKIT_HOME` with `monitors` and `events` tables in WAL mode. |
| `rolekit monitor register <name> --scope <scope> --interval <secs> --late-after <n>` | Registers one monitored source with its scope and deadline threshold. |
| `rolekit beat <name> --ok --count <N> --proof <proof>` | Records a healthy check. `--count 0` is a valid empty read and keeps state `ok`. |
| `rolekit beat <name> --fail --reason <reason>` | Records a failed read as a distinct record type from an empty read (`P5`). |
| `rolekit beat <name> --needs-hands --runbook <step>` | Sets state `needs-hands`, stores the manual runbook step, and stops retries and model wakes. |
| `rolekit tick [--now <utc-iso8601>]` | Evaluates every monitor deadline against the current or injected clock, updates states, and emits due alarms. |
| `rolekit drill blind-reader` | Runs the offline acceptance drill on the fake runner and injected clock. |
| `rolekit version` | Prints the compiled binary version and embedded git SHA. |

## Store Tables

### `monitors`

| Column | Type | Constraint and meaning |
|---|---|---|
| `name` | TEXT | Primary key. Unique monitor identifier. |
| `scope` | TEXT | Non-empty security scope (Decision 3). |
| `interval_secs` | INTEGER | Expected check cadence in seconds. |
| `late_after` | INTEGER | Number of missed intervals before `ok` transitions to `late`. |
| `state` | TEXT | One of `ok`, `late`, `failing`, `needs-hands`. |
| `last_ok_at` | TEXT | UTC timestamp of last `--ok` beat, or null. |
| `last_beat_at` | TEXT | UTC timestamp of last beat of any kind. |
| `last_beat_kind` | TEXT | One of `ok`, `fail`, `needs-hands` (separates empty read from failure). |
| `last_count` | INTEGER | Item count from last `--ok` beat. |
| `last_proof` | TEXT | Cursor or proof string from last `--ok` beat. |
| `episode_id` | INTEGER | Active failure episode identifier, or null when `ok`. |
| `repeat_count` | INTEGER | Suppressed repeat alarms or failed beats inside the current episode. |
| `runbook_step` | TEXT | Manual step attached when state is `needs-hands`. |
| `canary_required` | INTEGER | Boolean flag (`0` or `1`). Set to `1` after a tool upgrade until a canary read passes. |
| `updated_at` | TEXT | UTC timestamp of last state mutation. |

### `events`

| Column | Type | Constraint and meaning |
|---|---|---|
| `id` | INTEGER | Primary key, monotonic autoincrement. |
| `scope` | TEXT | Non-empty security scope. |
| `kind` | TEXT | Event type (`beat_ok`, `beat_fail`, `alarm_raised`, `alarm_suppressed`, `recovered`, `needs_hands`). |
| `subject` | TEXT | Monitor name or target entity. |
| `detail_json` | TEXT | Structured non-client metadata (episode id, repeat count, proof cursor, reason). |
| `created_at` | TEXT | UTC timestamp stamped by the CLI clock. |

## What It Retires

Retire these items in the same change once the exit test passes (`R8`):

- `readers_watch.py`
- Reader-to-Account-Manager wakes (`check.sh`)
- `watched.json` supervisor session ids

## Dependencies

- Phase 0 prerequisites in existing operator tools (outside this repository).
- No internal `rolekit` phase dependencies (Decision 12).

## Acceptance Test Drill: `rolekit drill blind-reader`

Verbatim requirement from the plan:

> `rolekit drill blind-reader`: one ok beat with count 0 leaves `ok`. Clock +3 intervals: `tick` prints exactly one alarm, a second `tick` prints none. 20 failed beats: one alarm, zero model wakes. One ok beat: one "recovered" line with the cursor. With `ROLEKIT_HOME` unset every command exits non-zero.

Drill steps executed offline on `ROLEKIT_HOME=$(mktemp -d)`, fake runner, and injected clock:

1. Isolation guard check: unset `ROLEKIT_HOME`, then run `rolekit tick`, `rolekit beat demo --ok --count 0 --proof p0`, and `rolekit drill blind-reader`. Assert every invocation exits non-zero and touches no host file.
2. Sandbox setup: set `ROLEKIT_HOME=$(mktemp -d)` and fake runner. Run `rolekit init`. Register monitor `reader-a` with `--scope default --interval 300 --late-after 3`.
3. Empty read stays `ok`: at clock `T0`, run `rolekit beat reader-a --ok --count 0 --proof cursor-0`. Assert monitor state is `ok`, `last_beat_kind` is `ok`, `last_count` is `0`, and emitted alarms equal `0`.
4. Silence alarms once: advance clock to `T0 + 901s` (+3 intervals) and run `rolekit tick`. Assert monitor state is `late` and stdout prints exactly one alarm line.
5. Second tick stays silent: advance clock to `T0 + 1201s` and run `rolekit tick`. Assert stdout prints zero alarm lines, `repeat_count` increments by 1, and fake runner records zero model wakes.
6. Repeated failure beats alarm once: register `reader-b` and send 20 consecutive `rolekit beat reader-b --fail --reason timeout` calls. Assert state is `failing`, total emitted alarms equal `1`, `repeat_count` equals `19`, and fake runner records zero model wakes.
7. Recovery emits cursor: run `rolekit beat reader-b --ok --count 4 --proof cursor-4`. Assert state returns to `ok`, `episode_id` clears, and stdout emits exactly one `recovered` line containing `cursor-4`.
8. Canary gate after upgrade: mark `canary_required = 1` on `reader-a`. Assert a normal beat cannot clear `canary_required` until a passing canary read executes.

## Exit Test

1. Offline build gate: `cargo test` and `rolekit drill blind-reader` pass on the installed release binary (`P11`).
2. Live soak: external readers and CI billing each emit `rolekit beat`. Over 7 days live, every outage alarms once inside its deadline.
3. Retirement: delete `readers_watch.py`, reader-to-AM wakes, and `watched.json` supervisor ids in the same change.
