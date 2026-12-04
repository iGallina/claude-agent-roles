# Phase 1: monitor, fake adapter and sandbox guard

Summary: Phase 1 builds the `rolekit` crate, the store with `monitors` and `events`, the monitor (`beat`, `tick`), the `fake` adapter, the role key parser and the sandbox guard. It has no dependency on a later phase.

**Phase 1 makes silence visible: each outage of a reader gives exactly one alarm and one recovery line.** Each test and each drill runs offline: `ROLEKIT_HOME` from `rolekit init --sandbox`, the `fake` adapter, an injected clock, no network. Names and requirement IDs come from [SPEC.md](../SPEC.md). Where this file and `SPEC.md` differ on a name or a requirement, `SPEC.md` wins.

## Scope

| Area | Deliverable |
|---|---|
| Crate | A fresh `crates/rolekit/` from the seed crate, imported with no git history. The leak scan runs before the first push. The binary embeds its git SHA. |
| Role key | The parser of `SPEC.md` Section 3 (`KEY-1` to `KEY-3`). The roster check (`KEY-4`) arrives in Phase 2. |
| Store | `rolekit init` makes one SQLite file in WAL mode with `monitors` and `events`. |
| Monitor (C3) | `beat`, `tick`, the four states, one alarm for each episode, the repeat counter, the `RECOVERED` line, the canary read. |
| `fake` adapter | The six runner calls in memory under `adapters/fake/`. It counts model wakes. |
| Sandbox guard | `GEN-1` and `GEN-2`. |
| Live wiring | Each reader and the CI billing check call `rolekit beat` once for each run. |

## Commands

| Command | Purpose |
|---|---|
| `rolekit init [--sandbox]` | Makes the store. `--sandbox` marks the home as a sandbox for tests and drills. |
| `rolekit monitor register <name> --scope <scope> --interval <secs> --late-after <n>` | Registers one monitor. |
| `rolekit monitor require-canary <name>` | Sets `canary_required` after a tool upgrade. |
| `rolekit beat <name> --ok --count <N> --proof <p> [--canary]` | Records a healthy read. `--count 0` is healthy. |
| `rolekit beat <name> --fail --reason <r>` | Records a failed read. |
| `rolekit beat <name> --needs-hands --runbook <step>` | Records that the owner must do a step by hand. |
| `rolekit tick [--now <time>]` | Compares each deadline with the clock and prints the alarms that are due. |
| `rolekit drill blind-reader` | Runs the drill below. |
| `rolekit version` | Prints the version and the embedded git SHA. |

## Column types

Names are in the Field names table of `SPEC.md`. This table adds the SQLite types.

| Table | TEXT | INTEGER |
|---|---|---|
| `monitors` | `name` (primary key), `scope`, `state`, `last_ok_at`, `last_beat_at`, `last_beat_kind`, `last_proof`, `runbook_step`, `updated_at` | `interval_secs`, `late_after`, `last_count`, `episode_id` (null when `ok`), `repeat_count`, `canary_required` (0 or 1) |
| `events` | `scope`, `kind`, `subject`, `detail_json`, `created_at` | `id` (primary key, grows by 1) |

`detail_json` holds the episode id, the repeat count, the proof and the reason. It holds no client text.

## Retires

In the same change, after the exit test passes: the pre-existing reader monitor script, the reader-to-Account-Manager wakes, and the supervisor session ids in its watch list.

## Drill: `rolekit drill blind-reader`

The plan requires: one ok beat with count 0 leaves `ok`. Clock +3 intervals: `tick` prints exactly one alarm, and a second `tick` prints none. 20 failed beats: one alarm, zero model wakes. One ok beat: one recovery line with the cursor. With `ROLEKIT_HOME` unset, every command exits non-zero.

1. Unset `ROLEKIT_HOME`. Run `rolekit tick`, `rolekit beat demo --ok --count 0 --proof p0` and `rolekit drill blind-reader`. Each one exits non-zero and writes no file.
2. Set `ROLEKIT_HOME` to a fresh temporary directory. Run `rolekit init --sandbox`. Register `reader-a` with `--scope default --interval 300 --late-after 3`.
3. At `T0`, run `rolekit beat reader-a --ok --count 0 --proof cursor-0`. State is `ok`, `last_beat_kind` is `ok`, `last_count` is 0, and no alarm prints.
4. Run `rolekit tick --now T0+901s`. State is `late`. Stdout has exactly one line `ALARM reader-a late`.
5. Run `rolekit tick --now T0+1201s`. Stdout has no `ALARM` line. `repeat_count` is 1. The `fake` adapter counts 0 model wakes.
6. Register `reader-b`. Send 20 `rolekit beat reader-b --fail --reason timeout`. State is `failing`, `last_beat_kind` is `fail`, exactly one `ALARM reader-b failing` line printed, `repeat_count` is 19, and model wakes are 0.
7. Run `rolekit beat reader-b --ok --count 4 --proof cursor-4`. State is `ok`, `episode_id` is null, and stdout has exactly one line `RECOVERED reader-b cursor-4`.
8. Run `rolekit monitor require-canary reader-a`. An `--ok` beat with no `--canary` leaves the episode open and `canary_required` at 1. An `--ok --canary` beat closes the episode and clears the flag.
9. Run `rolekit beat reader-b --needs-hands --runbook "pair the device"`. State is `needs-hands`, `runbook_step` holds the text, and 3 more `tick` calls print no alarm and wake no model.

## Requirement tests

| ID | Test |
|---|---|
| GEN-1 | `drill blind-reader` step 1 |
| GEN-2 | `cargo test guard::drill_refuses_home_without_sandbox_mark` |
| GEN-3 | `cargo test cli::exit_codes_0_2_1` |
| GEN-4 | `cargo test cli::version_prints_sha` |
| GEN-5 | `drill blind-reader` steps 4 and 5 |
| KEY-1 | `cargo test key::tests::label_rules` |
| KEY-2 | `cargo test key::tests::length_limit` |
| KEY-3 | `cargo test key::tests::refuses_session_id_shapes` |
| STO-1 | `cargo test store::one_wal_file` |
| STO-2 | `cargo test store::scope_not_empty` |
| STO-3 | `cargo test store::events_append_only` |
| MON-1 | `drill blind-reader` step 3 |
| MON-2 | `drill blind-reader` steps 3 and 6 |
| MON-3 | `drill blind-reader` step 4 |
| MON-4 | `drill blind-reader` steps 5 and 6 |
| MON-5 | `drill blind-reader` step 6 |
| MON-6 | `drill blind-reader` step 7 |
| MON-7 | `drill blind-reader` step 9 |
| MON-8 | `drill blind-reader` step 8 |
| MON-9 | `cargo test monitor::quiet_hours_hold_alarm` |
| MON-10 | Exit test 2 |
| RUN-1 | `cargo test fake::six_calls` |
| RUN-2 | `cargo test fake::spawn_labels_and_session` |

## Exit test

1. `cargo test` and `rolekit drill blind-reader` pass on the installed binary.
2. Live for 7 days: each reader and the CI billing check call `beat`, and each outage gives exactly one alarm inside its deadline.
3. The three items under "Retires" are deleted in the same change.
