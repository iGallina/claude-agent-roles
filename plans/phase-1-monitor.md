# Phase 1: Monitor, Spec Skeleton, Fake Runner, and Isolation Guard

Summary: Build the Rust CLI skeleton (`kit`), the liveness monitor (`C3`), the offline fake runner, and the sandbox isolation guard (`P9`). Ship this phase first to close silent reader failures with zero internal kit dependencies.

**Phase 1 delivers the standalone binary foundation and the `beat`/`tick` monitor.** Every test and drill runs offline on a temporary `$KIT_HOME`, a fake runner, and an injected clock.

## Scope

| Area | Deliverable |
|---|---|
| `C1` skeleton | Rust crate (`crates/kit/`) imported without git history from the private seed. Run `python3 scripts/leak_scan.py` before the first push. Embed the build git SHA (P11) and implement the `SPEC.md` Section 2 role-key parser. |
| `C3` monitor | Local SQLite store bootstrap (`monitors`, `events` tables with `scope`), `beat` and `tick` commands, states `ok`, `late`, `failing`, `needs-hands`, episode deduplication, repeat counters, `recovered` output with cursor/proof, and post-upgrade canary reads. |
| Fake runner | `adapters/fake/` implementing all six runner interface calls (`spawn`, `send`, `list`, `inspect`, `archive`, `observe`) in memory for offline drills with zero model wakes and zero accounts. |
| Isolation guard (P9) | Every command refuses to run and exits non-zero when `$KIT_HOME` is unset. Tests and drills refuse to run without a sandbox `$KIT_HOME` and the fake runner. |

## Commands

| Command | Purpose |
|---|---|
| `kit init` | Creates the SQLite database under `$KIT_HOME` with `monitors` and `events` tables in WAL mode. |
| `kit monitor register <name> --scope <scope> --interval <secs> --late-after <n>` | Registers one monitored source with its scope and deadline threshold. |
| `kit beat <name> --ok --count <N> --proof <proof>` | Records a healthy check. `--count 0` is a valid empty read and keeps state `ok`. |
| `kit beat <name> --fail --reason <reason>` | Records a failed read as a distinct record type from an empty read (P5). |
| `kit beat <name> --needs-hands --runbook <step>` | Sets state `needs-hands`, stores the manual runbook step, and stops retries and model wakes. |
| `kit tick [--now <utc-iso8601>]` | Evaluates every monitor deadline against the current or injected clock, updates states, and emits due alarms. |
| `kit drill blind-reader` | Runs the offline acceptance drill on the fake runner and injected clock. |
| `kit version` | Prints the compiled binary version and embedded git SHA. |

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

Retire these items in the same change once the exit test passes:

- `readers_watch.py`
- `check.sh` wakes to the Account Manager
- `watched.json` supervisor session ids

## Dependencies

- Pre-kit prerequisite (Migration Step 0): land pending fixes in existing operator tools and pin browser automation.
- No internal kit phase dependencies (Decision 12).

## Acceptance Test Drill: `kit drill blind-reader`

Verbatim requirement from the plan:

> `kit drill blind-reader`: one ok beat with count 0 leaves `ok`. Clock +3 intervals: `tick` prints exactly one alarm, a second `tick` prints none. 20 failed beats: one alarm, zero model wakes. One ok beat: one "recovered" line with the cursor. With `KIT_HOME` unset every command exits non-zero.

Drill steps executed offline on `KIT_HOME=$(mktemp -d)`, fake runner, and injected clock:

1. **Isolation guard check.** Unset `KIT_HOME`. Run `kit tick`, `kit beat demo --ok --count 0 --proof p0`, and `kit drill blind-reader`. Assert every invocation exits non-zero and touches no host file.
2. **Sandbox setup.** Set `KIT_HOME=$(mktemp -d)` and fake runner. Run `kit init`. Register monitor `reader-a` with `--scope default --interval 300 --late-after 3`.
3. **Empty read stays `ok`.** At clock `T0`, run `kit beat reader-a --ok --count 0 --proof cursor-0`. Assert monitor state is `ok`, `last_beat_kind` is `ok`, `last_count` is `0`, and emitted alarms equal `0`.
4. **Silence alarms once.** Advance clock to `T0 + 901s` (+3 intervals). Run `kit tick`. Assert monitor state is `late` and stdout prints exactly one alarm line.
5. **Second tick stays silent.** Advance clock to `T0 + 1201s`. Run `kit tick`. Assert stdout prints zero alarm lines, `repeat_count` increments by 1, and fake runner records zero model wakes.
6. **Repeated failure beats alarm once.** Reset or use a fresh monitor `reader-b`. Send 20 consecutive `kit beat reader-b --fail --reason timeout` calls. Assert state is `failing`, total emitted alarms equal `1`, `repeat_count` equals `19`, and fake runner records zero model wakes.
7. **Recovery emits cursor.** Run `kit beat reader-b --ok --count 4 --proof cursor-4`. Assert state returns to `ok`, `episode_id` clears, and stdout emits exactly one `recovered` line containing `cursor-4`.
8. **Canary gate after upgrade.** Mark `canary_required = 1` on `reader-a`. Assert a normal beat cannot clear `canary_required` until a passing canary read executes.

## Exit Test

1. **Offline build gate:** `cargo test` and `kit drill blind-reader` pass on the installed release binary (P11).
2. **Live shadow and soak (Migration Step 1):** External readers and CI billing each add one `kit beat` line. Over 7 days, every reader outage produces exactly one alarm inside its deadline.
3. **Retirement:** Delete `readers_watch.py`, `check.sh` AM wakes, and `watched.json` supervisor ids in the same change.
