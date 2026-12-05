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

### Write lock held during the adapter call of a spawn or delegate

The store write lock stays held while the adapter starts the session during `spawn` or `delegate`. Another write waits until the call returns. This keeps the spawn or delegate atomic (`SPN-6`). A two-phase design (reserve, call the adapter, commit) would release the lock during the call. It is future work.
