# Runbook

Summary: the steps an operator runs to install `rolekit`, load a roster, run the drills and read the state. Each command here runs offline on a sandbox home.

`rolekit` controls only what passes through `rolekit`. Where a verb is `detected` or `open` in `rolekit doctor`, treat the control as a report, not a lock ([limits](limits.md)).

## 1. Install

1. Download the tagged binary for your platform from the release page, or build from source: `cargo build --release -p rolekit`. The binary is `target/release/rolekit`.
2. Put it on `PATH`. Run `rolekit --version`. It prints `rolekit <version>`.

## 2. Sandbox first

```sh
ROLEKIT_HOME="$(mktemp -d)"; export ROLEKIT_HOME
rolekit init --sandbox
rolekit doctor
rolekit pool upsert default --provider default --scope default --wip-limit 2
rolekit spawn --role task-worker+x
```

`rolekit init --sandbox` makes a temporary home and marks it. `rolekit doctor` prints a tag on a tagged release, or a SHA with a dirty mark on a working tree (the fleet must not run a working tree, `REL-4`). `init` seeds no pool, so register one with `pool upsert` before `spawn`. Tests and drills run only in a sandbox home, with an offline adapter (`GEN-2`). With `ROLEKIT_HOME` unset, every command except `help`, `version` and `build` exits non-zero (`GEN-1`).

## 3. Load a roster

| Preset | File | Roles |
|---|---|---|
| `solo` (default) | `presets/solo.json` | `owner-desk`, `task-worker`, `researcher` |
| `six-roles` | `presets/six-roles.json` | the six roles of the README |

With no `roster.json` in `ROLEKIT_HOME`, `rolekit` loads `solo`. To use another roster, pass `--preset <file>` to `init` or copy the file to `$ROLEKIT_HOME/roster.json`. A private roster stays outside this repository.

Each ephemeral role in a preset sets `done_when` to `true`. That is the generic accept-report command: `tick` archives the role after a `DONE` report. Replace `true` in your roster with the command that proves the report of that role; `tick` runs it as the operator and takes it from the roster only (`LIF-8`).

An operator spawn (no `ROLEKIT_SESSION`) reports to the roster `parent` of the role. With one live holder of that type in the scope, the reports go to it. With several, the spawn is refused until `--reply-to <ROLE_KEY>` names one. With none, a parent that takes a bare key (for example `chief-of-staff`) keeps the reports waiting for its holder. A parent that needs an area is refused: spawn the parent first, so a `six-roles` fleet starts from the top of the chain.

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
| `rolekit drill desk-flood` | 5 | 1 000 creates from 20 roles and the executor lane (steps 1 to 8) keep caps, dedupe and recovery items. |
| `rolekit drill adapter --fixture paseo` | 5 | The `paseo` adapter replays recorded observations with no daemon. |
| `rolekit drill bad-summarizer` | 5 | Bad summary output shows the raw view and raises no alarm. |

`scripts/second_adopter.sh` runs all of them in order and prints one line for each.

## 5. Generate the prompts

`rolekit build` writes `.claude/agents/*.md`, `paseo/*.md` and the roster block of `PROTOCOL.md` from `roles/*.md`. Pass `--roster <file>` to filter roles and apply per-role overrides (`model`, `options.thinking`, `provider`) from a roster JSON file. `rolekit build --check` exits `1` and names each stale file. `scripts/build.py` gives the same prompt output and stays until the fleet runs `rolekit build`.

## 6. Daily reading

| Command | Shows |
|---|---|
| `rolekit status` | desk count, overdue count, oldest desk item, the counters |
| `rolekit doctor` | installed SHA or tag, capability of each verb, leases with no session, sessions with no lease |
| `rolekit list [--all] [--json]` | each role key with its live status |
| `rolekit sweep` | drops archived or gone ephemeral entries |

A monitor in `needs-hands` prints the runbook step that needs a person. Do that step, then send the beat.

## 6a. Widen a desk rule (owner flow)

A rule that sends fewer desk items to the owner needs an owner approval bound to one slice (DSK-17). Steps:

1. A session runs `rolekit ask --options <FILE>`, with the text `desk-rule:<project>:<class>` in a label of the options file (the slice to widen). The ask must classify as `one-way`: `approval record` refuses any other ask.
2. The owner approves. The operator runs `rolekit approval record --key ASK-<id> --origin <FILE>`.
3. The operator runs `rolekit desk advisor rule --scope SCOPE --slice <project>:<class> --direction widen --approval ASK-<id>`. One approval widens one slice once.

## 7. Release

1. `ci.yml` passes on the commit.
2. Push a tag `v<version>`. `release.yml` runs the gate, builds the static binaries, and creates a draft release (`gh release create --draft`).
3. The repository owner reviews the draft release and approves publishing it on the GitHub Releases page (click Publish release). `release.yml` uses no GitHub Actions deployment environment; if a fork adds one, configure required reviewers in repository Settings -> Environments first.
4. Install the tagged binary. Run one drill on the installed copy. Only then is the phase done.

## 8. The digest

The digest sends the rows of one role as one grouped message, when a timing rule says so. It is off
until the home has a `digest.json`. Files to install are in [`templates/digest/`](../templates/digest).

What changes while it is on:

- `deliver` and a cold rotation leave the queued rows of that role to the digest job. A reply that the
  role awaits, and an open ask that a new holder has not seen, still go by `deliver`.
- A row is `delivered` when a digest that printed it left, and `closed` when its item closed first.
- The plain stop of a coordinator that reports to the role becomes one `report` row.
- A turn of the holder keeps digests back up to the hold ceiling (below).
- `answer` by the holder closes the digest item of the ask. `--keep-open` keeps it, `--closes IDS`
  closes other items.

The timing is the home `wake-table.json`, the same one `deliver` reads. The three `max_wait` rows
(`report`, `notification`, `answer`) therefore make those kinds ride for every role.

### The hold ceiling

`hold_max` in `digest.json` is optional and is read for the digest role only. It covers its digests and
its watch lines. Every other role keeps the `hold_max` of the wake table.

| `hold_max` | What happens in a long turn | What it costs |
|---|---|---|
| unset (public default: the wake table, 2 h) | after the ceiling, digests are sent into the turn | the holder gets several digests that it reads only at the end of the turn, and the one second call of an ask can be spent there |
| a duration, such as `"6h"` | the same, later | a blocker waits that long |
| `"none"` | nothing is sent until the turn ends | a blocker waits as long as the turn. A turn state stuck at busy holds everything, the fallback too, and the signal for it is the one held alert of a fast item, in the log of the job |

The maintainers' own install takes `"none"`. `deliver` does not read this key: the rows that the digest
leaves to it, and its `hold-ceiling` alarm, keep the time of the wake table.

### Install

Needed first: something must run `rolekit tick` on a schedule. The two job files do not. A delegated
coordinator that stops with no report is told by `tick` only, not by the digest job.

1. Check the store: `rolekit status`. The role must have a holder, and its scope must be the scope of
   the rows: a row of another scope is refused, as by `deliver`.
2. Copy `wake-table.json` to `$ROLEKIT_HOME/`. If the home has one, add the three `max_wait` rows to it.
3. Copy `digest.json` to `$ROLEKIT_HOME/`. Set `role` to the role key, and `repos` to the task names
   that stand for a repository.
4. In both `.plist` files replace `@ROLEKIT_BIN@`, `@ROLEKIT_HOME@` and `@PATH@` (the directories of
   `paseo` and `gh`; the files add the system directories, which `launchd` does not give a job). Copy
   them to `$HOME/Library/LaunchAgents/`.
5. `mkdir -p "$ROLEKIT_HOME/digest"`
6. `launchctl bootstrap gui/$(id -u) "$HOME/Library/LaunchAgents/rolekit-digest-tick.plist"`, and the same
   for the fallback file.
7. Check the job in its own environment. A run by hand has the `PATH` of your shell and proves nothing.
   With the holder idle, and from a shell that is not a session:
   1. Write a one-line file and queue it: `rolekit send --to-role <role> --payload <file>`. It prints
      `row <N>`.
   2. `launchctl kickstart gui/$(id -u)/rolekit.digest.tick`
   3. Read `$ROLEKIT_HOME/digest/tick.log`: it must hold no error from `paseo`.
   4. `sqlite3 -readonly "$ROLEKIT_HOME/rolekit.db" "SELECT status FROM messages WHERE id = <N>"` must
      print `delivered`. If it does not, undo the install (below) and fix `@PATH@`.

### Undo

1. `launchctl bootout gui/$(id -u)/rolekit.digest.tick`, and the same for `rolekit.digest.fallback`.
2. Remove `$ROLEKIT_HOME/digest.json`. The next `deliver` sends every row that is still `queued`.
3. Put the old `wake-table.json` back.

### Limits

- A `paseo send` that passes its time limit (150 s) is repeated under the same id. The job first
  looks for the text in the transcript of the holder. The holder can still get that digest twice when
  it has no Claude transcript, or when `paseo` still holds the message for the end of a turn.
- An alarm for the owner is only printed, into the log of the job, and counts as raised. Read that
  log, or send it to a channel that reaches the owner.
- A coordinator that `send` delegated, with an order that no report covers, gets no "stopped" line,
  also while it waits for its own child. Without a scheduled `rolekit tick` nothing tells its stop.
- The digest role holds one scope. A row of another scope is refused.
- Only Claude transcripts are read. A session of another provider raises no open-call and no
  unanswered-prompt alert, and its stops do not reach the digest.
- The job calls no model: items are grouped by code.
