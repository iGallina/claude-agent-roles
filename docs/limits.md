# Limits

Summary: what `rolekit` shows and does not fix. Each row names what the operator sees instead. These are the limits of `SPEC.md` Section 16.

`rolekit` controls what passes through `rolekit`. It does not claim full enforcement while a verb is `detected` or `open` (`ADP-5`).

| `rolekit` does not | What the operator sees |
|---|---|
| Decide strategy or owner-only facts | `rolekit status`: desk count, overdue count, oldest desk item, the counters. |
| Do a step that needs hands | The monitor state `needs-hands` with the runbook step. |
| Judge an outward draft | A draft bound to its source revision. It becomes stale when the thread moves. |
| Make capacity | `closed until <T>` on spawn. A provider that the roster does not allow stays not allowed. |
| Answer a `one-way` permission prompt | One `BLOCKED` row with the exact call. |
| Isolate data across the host OS or across machines | The capability matrix of `rolekit doctor`. `rolekit` checks `scope` at spawn, delivery, desk views and push. |
| Read external channels or draw the UI | Readers and the UI stay external. Each reader owes one `beat`. |
| Report the failure of its own host | A documented limit. A local monitor needs an independent observer. |
| Build itself with the fleet that it runs | The fleet runs a tagged release (`REL-4`). |
| Filter `status` by the scope of the caller | `rolekit status` under a real session prints the counters of each scope; it refuses a session with no active lease. |

## What to do with each limit

- Treat `detected` as an alarm, not a lock. Read the alarm the same tick.
- Keep an independent observer (another machine, or a hosted check) for the host that runs the monitor.
- Keep readers outside `rolekit`. A reader that is silent is a reader that never called `beat`; the monitor turns that into one alarm.
- A model drafts text. Code owns each control decision (`SPEC.md` Section 15).

## Known limits

### Write lock and reservation during the adapter call of a spawn or delegate

`spawn` and `delegate` use a two-phase design (reserve, run, commit) so the store write lock is not held while the adapter starts the session (`SPN-6`). A crash between reserve and commit leaves a reservation for that role key and pool slot until it expires (`ROLEKIT_SPAWN_TIMEOUT_SECS + 30 s`, default `150 s`).

### Accepted limits of v0.1.0

Each limit fails closed or gives no authority inside `rolekit`. The release accepts them.

- **R-1, blank session.** Most operator verbs still refuse a blank `ROLEKIT_SESSION`; `outward approve|send|probe|reconcile`, `approval record`, `door mark-reversible` and `operator init` treat a blank value as no session (the caller then needs the token as the operator).
- **R-2, requirement id in a refusal.** A refusal exits 2 and names the requirement id of the verb, among others (`GEN-6`, `LIF-1`, `STO-5`, `ORG-1`, `DOOR-5`, `DOOR-6`, `LSE-1`). Do not match one id across verbs.
- **R-3, first use of `operator init`.** On a live home with no token on record, any caller with no session runs `operator init` and becomes the operator. The token file check tests the group and other bits only (0400 and 0700 pass).
- **R-4, no central caller resolve.** Each verb checks its own caller. `cli::run` does not resolve a set session for every command, so a verb added later needs its own check. The refusal matrix covers 19 of about 60 verb forms and asserts exit 2 only.
- **R-5, payload copy before the caller check.** `store_payloads` copies a payload into `$ROLEKIT_HOME/payloads` before `report` resolves the caller. A refused call can leave that copy.
- **R-6, `presets generate`.** It writes files with no proof, and `rolekit` never reads them back. Generate again before an install. A role name that holds `/` is not refused.
- **R-7, `req: exit-2`.** The `refused` row of an `Ok(2)` result (for example `desk close` on an unknown key) holds `"req": "exit-2"`, not the requirement id.
- **`operator_proof` has no scope column.** The operator proof is one row per home.
- **`status` counters.** Under a real session, `rolekit status` prints the counters of each scope, not only the scope of the caller.


### The chain

- **A late report is not read.** A question, a prompt, PARTIAL, BLOCKED, an error, a failed `done_when` or a deadline ends the chain with one wake. `tick` reads nothing more for it, and there is no resume. A report that a child sends after the wake stays unread. The wake file names the step, the child, the row and the command that stops the child: the `cancel` verb of `chain`, with the chain id (the owner of the chain only).
- **A child that waits keeps its lease.** After such a wake the child still runs and holds its pool slot, until the owner cancels the chain. A child whose turn failed, or whose session is gone, loses its lease and is archived at once. A child that is only idle with no report wakes the owner and keeps its lease.
- **No rotation for a chain child.** The lifecycle never rotates it, for a failed turn or for the context budget: a new session would have no brief and the roster model.
- **A spawn that was lost.** A step is never started twice. When the process dies during a spawn, the owner is woken at the step deadline, and the session that started can stay live with no lease.
- **A full or closed pool** in the middle of a chain keeps the step `pending`. `tick` tries again until the step deadline.
- **A held key or a provider outside the roster list refuses the start.** No session starts. A spawn reserves the key and the pool slot until it is bound.
- **A forced stop can fail.** `chain cancel` then exits non-zero and names the session that is still live; the chain is cancelled, so stop that session by hand. A child that started but was not bound is stopped, and the step waits; when the stop fails, the chain ends with a wake that names the session, and a cancelled or ended chain sends an alarm row instead.
