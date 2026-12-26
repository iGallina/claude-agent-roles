# Adapter guide

Summary: how to add a runner adapter. An adapter turns the six calls of `rolekit` into the commands of one harness.

## The six calls

| # | Call | Input | Output |
|---|---|---|---|
| 1 | `spawn` | role spec, provider, model, option map, permission preset, labels, prompt path | session id |
| 2 | `send` | session id, message text | delivery status |
| 3 | `list` | none | live sessions with labels |
| 4 | `inspect` | session id | context size, turn health, age of an open prompt, labels |
| 5 | `archive` | session id | archive status |
| 6 | `observe` | cursor | events and the next cursor |

`observe` events: turn failure, archive outside `rolekit`, permission prompt, unsupported model, exit with no report.

## Rules for each adapter

- `spawn` attaches the labels `role`, `spawned_by_role` and `scope`, and sets `ROLEKIT_SESSION` to the session id (`RUN-2`).
- The adapter declares one capability level for each verb: `spawn`, `send`, `report`, `rotate`, `archive`, `gate`. The levels are `enforced`, `detected` and `open` (`ADP-1`).
  - `enforced`: a harness hook denies a call that does not pass through `rolekit`.
  - `detected`: `tick` finds the effect in one tick and raises one alarm.
  - `open`: neither.
- The adapter lists the runner versions it was tested against. It refuses any other version with `ADP-1` and names the nearest tested version. A version is listed only with a recorded fixture set.
- Claim only what the level supports. Never write "enforced" for a `detected` or `open` verb (`ADP-5`).
- A `send` to a `retired` session never leaves the adapter (`ADP-3`). When the lease store cannot be opened or read, `send` fails closed and refuses with `ADP-3`.
- Label updates (`set` and `retire`) propagate to the harness (`paseo agent update <id> --label ...`), and id resolution for `inspect` and `archive` includes archived sessions (`paseo ls -g -a --json`).
- Event source of `paseo`: `rolekit tick` polls `paseo ls -g --json`, diffs it against the snapshot in `<home>/paseo-events/`, and prints one `observed ...` line for each archive outside `rolekit`, failed turn, stopped session and permission prompt (from `paseo permit ls --json`) older than 600 s. The first poll is a baseline. A stop is not a proof of failure: the line only reports it.
- `send` uses `--behavior queue`, so a message waits for a running turn and never interrupts it.
- Turn-end checks (`DSK-26`): wire `hooks/check-turn-end.py` as a harness Stop or turn-end hook to check each assistant turn (DSK-26). The `paseo` adapter also inspects live sessions' latest text turns via `paseo logs --filter text --tail 1 --json` during `rolekit tick`, sending the `DSK-26` refusal and recording one `refused` row in `events`.

## The three adapters

| Adapter | Harness | Use |
|---|---|---|
| `fake` | none, in memory | tests and drills. No account, no network, no model. |
| `paseo` | a harness with a daemon | live fleet. Passes a replay of recorded observations with no daemon. |
| `cli` | a harness with no daemon | any CLI that can start, message and stop a session. |

Select an adapter with `ROLEKIT_RUNNER=fake` (the default), `ROLEKIT_RUNNER=cli`, or `ROLEKIT_RUNNER=paseo`. Tests and drills run only offline on a sandbox home with `fake`, `cli` in the sandbox, or a `paseo` fixture replay (`GEN-2`).

## Turn state

`rolekit tick` and `rolekit deliver` first record the turn of each lease holder, from the `status` of one `paseo ls -g -a` (background agents too; archived rows are skipped): `running`, `idle` (also a turn that ended in `error`), `closed`, or `tool` while `paseo permit ls` shows an open permission prompt for that agent (some prompts stay open after the status is `idle`). The `waitingOn` count of an `ls` row (background work, awaited agents) does not make a holder busy. It excuses an idle child from the `stopped-no-report` alarm for `wait_excuse` from the moment it went idle (`wake-table.json`, default `30m`). A row waits while its receiver's turn is open, and a child that goes idle with no report wakes its owner. An adapter that cannot tell returns nothing, and only the operator verb `state` sets the state.

## Setting `spawn command` (`paseo` adapter)

A host may need a wrapper around the start of a session: a new workspace for each task, a title, an account label. Set `ROLEKIT_SPAWN_COMMAND` to a JSON array of strings (an argv, so no shell quoting applies). The `paseo` adapter then runs that argv in place of `paseo run`.

- The wrapper receives the argv you gave, then the flags that `paseo run` would receive, without the word `run`: `--no-wait -q --provider <p> --model <m> --env ROLEKIT_SESSION=<id> --label rolekit_session=<id>`, each role `options` entry as `--<key> <value>` (for example `--title`, `--new-workspace`), each spawn label as `--label <k>=<v>`, and the prompt as the last argument. If the wrapper needs the word `run`, put it in the array.
- The wrapper prints the agent id on stdout and exits `0`. The adapter reads that id as it reads the output of `paseo run`.
- The wrapper must pass `--env` and every `--label` to `paseo run` unchanged: rolekit finds the session only by the label `rolekit_session`. After exit `0`, the adapter looks up that label. With no agent that carries it, the adapter refuses the spawn. It archives the printed id only when that is the full id of an agent that appeared while the wrapper ran, has no `rolekit_session` label and holds no lease; else the refusal names the id, and you check that agent by hand.
- After a non-zero exit or a time limit, the adapter archives the agent that carries the label, if the wrapper started one.
- This cleanup runs `paseo archive --force`, because the new agent is normally running. When the archive fails, the refusal names the agent that is still live.
- A non-zero exit is a refusal. The error names the command, the exit status and the last lines of its stderr (at most 10). An empty stdout is a refusal too.
- Unset, blank or `[]`: the adapter runs `paseo run` as before. A value that is not a JSON array of non-empty strings, or a time limit that is not a whole number above 0, refuses each spawn with a usage error. The other verbs run; `rolekit doctor` names the bad setting.
- Time limit: `ROLEKIT_SPAWN_TIMEOUT_SECS` (default `120`). At the limit, the adapter kills the wrapper's process group and refuses the spawn. The limit also covers the end of stdout and stderr: a background child of the wrapper must close both (`>/dev/null 2>&1`).
- `spawn` and `delegate` reserve the role key and pool slot, run the wrapper outside the store's write transaction, and commit the lease after. Other sessions can write while the wrapper runs. Two spawns of one key still cannot both pass; a crash between reserve and commit leaves a reservation that expires after `ROLEKIT_SPAWN_TIMEOUT_SECS + 30 s` (default `150 s`).
- The setting changes only the start of a session. `send`, `ls`, `inspect` and `archive` still call `paseo`.

Example, with an invented wrapper `start-in-workspace` that creates a workspace and then calls `paseo run` with the flags it received:

```sh
export ROLEKIT_RUNNER=paseo
export ROLEKIT_SPAWN_COMMAND='["start-in-workspace","--account","acme-main"]'
rolekit spawn --role worker+ticket-1
# the wrapper runs as:
# start-in-workspace --account acme-main --no-wait -q --provider ... --env ROLEKIT_SESSION=... --label rolekit_session=... "<prompt>"
```

## Add one

1. Implement the six calls in a new file under `crates/rolekit/src/`. Return the closed errors of the runner interface, never a free string.
2. Declare the six levels. Start every verb at `open` and raise a level only with a test.
3. Record observations of the harness as fixtures. Add a replay test that needs no daemon.
4. Run the conformance suite on your adapter. It must pass on `fake` and on `cli` before you add a new one.
5. Run `rolekit doctor`. It must print each level and no literal session id outside `leases`.

## Conformance checklist

| Check | Pass when |
|---|---|
| Labels | all three labels read back from `list` |
| Env | `ROLEKIT_SESSION` is set in the child |
| Idempotent archive | a second `archive` of the same id succeeds |
| Gone session | `inspect` of an unknown id returns `NotFound`, not an error |
| Retired send | zero calls reach the harness |
| Replay | the fixture run needs no network and no daemon |

## Add a runner version

For the `paseo` adapter. Do each step in order. Never list a version before step 4 passes.

1. Install the version. Run `paseo --version` and confirm it prints that version.
2. Make `crates/rolekit/src/adapters/paseo/fixtures/<version>/`. Save the real output of `--version`, `ls -g --json`, `ls -g -a --json`, `inspect --json <id>` and `logs --filter text --tail 1 --json <id>`, one file for each.
3. Scrub every id, title, path, label and timestamp to synthetic values. Keep the keys and value types as the CLI prints them. Add `observations.json`, the replay file, with `runner_version` set to the version.
4. Add the version to `TESTED_RUNNERS` and to `fixture()` in `crates/rolekit/src/adapters/paseo/mod.rs`. Run `cargo test --workspace` and `python3 scripts/leak_scan.py`. The tests of ADP-1 check that each listed version has its fixture set and passes the gate.
5. Set `PINNED_RUNNER` to the newest listed version, which `rolekit doctor` prints.
