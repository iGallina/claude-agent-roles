# Runbook

Summary: the steps an operator runs to install `rolekit`, load a roster, run the drills and read the state. Each command here runs offline on a sandbox home.

`rolekit` controls only what passes through `rolekit`. Where a verb is `detected` or `open` in `rolekit doctor`, treat the control as a report, not a lock ([limits](limits.md)).

## 1. Install

1. Download the tagged binary for your platform from the release page, or build from source: `cargo build --release -p rolekit`. The binary is `target/release/rolekit`.
2. Put it on `PATH`. Run `rolekit --version`. It prints `rolekit <version>`.
3. Run `rolekit doctor`. A tagged release prints its tag. A working tree prints a SHA with a dirty mark, and the fleet must not run it (`REL-4`).

## 2. Load a roster

| Preset | File | Roles |
|---|---|---|
| `solo` (default) | `presets/solo.json` | `owner-desk`, `task-worker`, `researcher` |
| `six-roles` | `presets/six-roles.json` | the six roles of the README |

With no `roster.json` in `ROLEKIT_HOME`, `rolekit` loads `solo`. To use another roster, copy it to `$ROLEKIT_HOME/roster.json`. A private roster stays outside this repository.

## 3. Sandbox first

`ROLEKIT_HOME="$(mktemp -d)"; export ROLEKIT_HOME`, then `rolekit init --sandbox`, makes a temporary home and marks it. Tests and drills run only there, with the `fake` adapter (`GEN-2`). With `ROLEKIT_HOME` unset, every command exits non-zero.

## 4. Run the drills

Each exits `0` offline.

| Drill | Phase | Proves |
|---|---|---|
| `rolekit drill blind-reader` | 1 | A silent reader gives one alarm and one recovery line. |
| `rolekit drill lost-reply` | 2 | A reply to a lost session reaches the role holder. |
| `rolekit drill door-replay` | 2 | `two-way` proceeds, a deploy waits, one approval reaches the worker. |
| `rolekit drill replace-holder` | 3 | A holder that cannot take a turn is replaced with no call to it. |
| `rolekit drill spawn-gates` | 4 | One admission path for each spawn. |
| `rolekit drill closed-pool` | 4 | A closed pool refuses a spawn and says when it reopens. |
| `rolekit drill desk-flood` | 5 | The executor lane (steps 6 to 8) keeps its caps and its recovery items. |
| `rolekit drill adapter --fixture paseo` | 5 | The `paseo` adapter replays recorded observations with no daemon. |
| `rolekit drill bad-summarizer` | 5 | Bad summary output shows the raw view and raises no alarm. |

`scripts/second_adopter.sh` runs all of them in order and prints one line for each.

## 5. Generate the prompts

`rolekit build` writes `.claude/agents/*.md`, `paseo/*.md` and the roster block of `PROTOCOL.md` from `roles/*.md`. `rolekit build --check` exits `1` and names each stale file. `scripts/build.py` gives the same prompt output and stays until the fleet runs `rolekit build`.

## 6. Daily reading

| Command | Shows |
|---|---|
| `rolekit status` | desk count, overdue count, oldest desk item, the counters |
| `rolekit doctor` | installed SHA or tag, capability of each verb, leases with no session, sessions with no lease |
| `rolekit list [--all] [--json]` | each role key with its live status |
| `rolekit sweep` | drops archived or gone ephemeral entries |

A monitor in `needs-hands` prints the runbook step that needs a person. Do that step, then send the beat.

## 7. Release

1. `ci.yml` passes on the commit.
2. An owner approves the release (publishing is an owner gate).
3. Push a tag `v<version>`. `release.yml` builds the static binaries and attaches them.
4. Install the tagged binary. Run one drill on the installed copy. Only then is the phase done.
