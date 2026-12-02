# Kit Specification

Summary: This document specifies the code-controlled multi-agent kit (`kit`, working name). Code decides routing, spawns, leases, lifecycle transitions, permissions, liveness states, and alarms over one local SQLite store. A model writes task content and calls address-free verbs.

**The kit is one CLI binary that acts as the single door over one local SQLite store.** A role is a state file plus a queue, and a session is only a temporary visit to that role.

## 1. Conventions

The key words `MUST`, `MUST NOT`, `SHOULD`, `SHOULD NOT`, and `MAY` in this document follow RFC 2119 and RFC 8174.

| Term | Meaning |
|---|---|
| `kit` | Working name of the single CLI binary that enforces this specification. |
| Role | A durable responsibility defined in the roster, identified by a `role-key`. |
| Session | One live execution instance of a model harness, identified by an adapter `session_id`. |
| Holder | The single session that currently owns a role's active lease. |
| Operator | The human owner or an operator script acting under an operator identity. |
| Adapter | A module implementing the six-call runner interface for a concrete harness or test fake. |

## 2. Role-Key Grammar

Every address in commands, store rows, adapter labels, and briefs MUST be a `role-key`. A `session_id` MUST NOT parse as a `role-key`.

```abnf
role-key  = role-type *( "+" segment )
role-type = label
segment   = label
label     = alnum *( alnum / "-" )
alnum     = %x61-7A / %x30-39 ; lowercase ASCII a-z, digits 0-9
```

Normative parser rules:

1. A `label` MUST start and end with `alnum`, MUST NOT contain consecutive hyphens (`--`), and MUST be 1 to 32 bytes long.
2. A `role-key` MUST be at most 128 bytes long and MUST contain only lowercase ASCII letters, digits, hyphens, and `+`.
3. The parser MUST reject any string matching standard UUID form (`<8hex>-<4hex>-<4hex>-<4hex>-<12hex>`), uppercase letters, whitespace, colons, slashes, or underscores.
4. `role-type` MUST match a role type declared in the loaded roster (for example `cos`, `am`, `pm`, `pa`, `worker`, `researcher`).
5. Valid examples: `cos`, `am+client-a`, `pm+checkout`, `worker+fix-race`, `researcher+auth`.
6. The kit MUST resolve a `session_id` from `leases` only at adapter call time and MUST store `session_id` nowhere else.

## 3. Store and Scope Model

The kit MUST use one local SQLite database per machine, located under `$KIT_HOME`.

| Table | Purpose |
|---|---|
| `roster` | Role definitions, `may_spawn` edges, pool rules, and lifecycle thresholds loaded from git-tracked config or presets. |
| `leases` | Role-to-holder bindings with unique active `role_key` and monotonic `generation`. |
| `messages` | Ledger rows for deliveries, receipts, outcomes, and outward send states. |
| `monitors` | Registered liveness checks, deadlines, current state, episode id, and repeat counters. |
| `pools` | Provider/account capacity state, open/closed timestamps, and scope allowances. |
| `events` | Append-only audit log written by the door for every state transition and policy change. |

Scope rules:

1. Every operational row in `leases`, `messages`, `monitors`, `pools`, and `events` MUST carry a non-empty `scope` column.
2. The door MUST check `scope` compatibility before every spawn and every message delivery.
3. Message payloads MUST remain in files referenced by `payload_path`. SQLite rows MUST NOT hold client text inline.
4. When `$KIT_HOME` is unset, test and drill invocations MUST exit non-zero (P9).

## 4. Message Envelope and Verbs

### 4.1 Envelope Fields

| Field | Type | Normative rule |
|---|---|---|
| `id` | integer | Monotonic ledger identifier stamped by the store. |
| `idempotency_key` | string | Required, unique per logical message. A duplicate enqueue MUST return the existing row and MUST NOT trigger a second delivery. |
| `kind` | enum | One of `report`, `ask`, `answer`, `escalate`, `delegate`, `stopped-no-report`, `alarm`. |
| `from_role` | `role-key` | Stamped by code from the caller's active lease. |
| `to_role` | `role-key` | Computed by code from routing rules. Never read from session arguments. |
| `reply_to_role` | `role-key` | Target `role-key` for replies, inherited from spawn metadata or roster hierarchy. |
| `spawned_by_role` | `role-key` | `role-key` of the spawner, recorded at spawn time and attached as an adapter label. |
| `scope` | string | Security scope checked at spawn and delivery. |
| `holder_generation` | integer | Lease `generation` of the sender or acknowledging holder. |
| `status` | enum | Current state in the message state machine (Section 6). |
| `payload_path` | string or null | File path to message content, or null for payload-free alarms. |
| `due_at` | timestamp or null | Optional UTC deadline for `ask` and `escalate` rows. |
| `created_at` | timestamp | UTC timestamp stamped by the CLI clock. |

### 4.2 Session Verbs vs. Operator Verbs

Agent sessions MUST call address-free verbs only. A session MUST NOT name a receiver.

| Verb | Caller | Receiver computed by code |
|---|---|---|
| `kit report --status <STATE> [--payload <PATH>]` | Session | `reply_to_role` of the caller's spawn. |
| `kit ask --due <DURATION> --payload <PATH>` | Session | `reply_to_role` of the caller's spawn. |
| `kit answer --id <MSG_ID> --payload <PATH>` | Session | `from_role` of `<MSG_ID>`. |
| `kit escalate --payload <PATH>` | Session | One level up in the roster hierarchy. |
| `kit delegate --role <ROLE_KEY> --payload <PATH>` | Session | `<ROLE_KEY>`, checked against `may_spawn` and P7. |
| `kit pending` | Session | Reads unacknowledged rows addressed to caller's `role_key`. |
| `kit ack --id <MSG_ID>` | Session | Acknowledges `<MSG_ID>` if caller matches active `generation`. |
| `kit send --to-role <ROLE_KEY> --payload <PATH>` | Operator only | `<ROLE_KEY>`. Refused for agent session identities. |

## 5. Lease State Machine

At most one `active` lease MAY exist per `role_key`. Every bind or rotation MUST increment `generation` by 1 under a store write lock.

| State | Meaning |
|---|---|
| `vacant` | No live holder holds the role. Queue items wait in storage. |
| `active` | One live session holds the role at `generation = G`. |
| `rotating` | Replacement is in progress under lock. |
| `retired` | Previous holder ended. Any call with its `generation` is stale. |

### 5.1 Transitions

| From | Trigger | To | Normative behavior |
|---|---|---|---|
| `vacant` | `bind` (spawn or assign) | `active` | Increment `generation`. Store `holder_session_id`, `spawned_by_role`, `reply_to_role`, and `scope`. |
| `active` | `tick` or operator `rotate` | `rotating` then `active` | Acquire write lock so concurrent rotations produce exactly one holder. Cold start is the only path. A healthy old holder MAY attach one bounded note, and rotation MUST NOT wait for it. Retire old holder with zero required calls to it. Bind new holder with `generation + 1`. |
| `active` | `tick` or operator `archive` | `retired` | List active child leases before archiving. Call adapter `archive`. Record `events` row. |
| `active` | `tick` detects missing session or out-of-band archive | `vacant` | Raise one alarm within that tick. For perennial roles, lifecycle MAY spawn a cold-start replacement. |

### 5.2 Lease Invariants

1. Any `ack`, `report`, or mutating call with `generation < current_generation` or from a `retired` holder MUST fail with a non-zero exit code (P3).
2. `kit rotate` and `kit archive` called under a session identity MUST exit non-zero. Only `tick` and the operator MAY rotate or archive.
3. Pending messages addressed to a role during rotation MUST deliver to the new holder (`generation + 1`) and MUST NOT wake the retired holder.

## 6. Message State Machine

Delivery, receipt, and outcome MUST be recorded as three separate facts (P4).

| Record | Internal message | Outward send |
|---|---|---|
| Delivery | Adapter `send` succeeded for active holder `generation`. | Channel send request submitted. |
| Receipt | Live holder called `kit ack` with matching `generation`. | Channel probe read back permalink or message id. |
| Outcome | Work accepted, question answered, or escalation closed. | Item closed with verified receipt link. |

### 6.1 Internal Messages

| From | Trigger | To | Normative behavior |
|---|---|---|---|
| (new) | Enqueue with `idempotency_key` | `queued` | Atomic insert. Duplicate `idempotency_key` returns existing row. |
| `queued` | `deliver` with `active` lease | `delivered` | Resolve `holder_session_id` from `leases`, call adapter `send`, record delivery. Crash after enqueue and restart twice MUST yield one delivery. |
| `queued` | `deliver` with no live holder | `queued` | Hold in target role's queue and emit one payload-free alarm. MUST NOT forward to another role. |
| `delivered` | `ack` from active `generation` | `acked` | Record receipt. Stale `generation` MUST fail. |
| `delivered` | `tick` passes `due_at` on `ask` | `delivered` | Raise one alarm per overdue episode. |
| `acked` | Outcome recorded (done-when check or `answer`) | `closed` | Record outcome and close row. |

When a child session stops without calling `kit report`, lifecycle MUST insert one `stopped-no-report` row addressed to `reply_to_role`.

### 6.2 Outward Sends

| From | Trigger | To | Normative behavior |
|---|---|---|---|
| `pending_approval` | Owner approves exact text | `approved` | Bind approval to exact payload hash and source-thread revision. |
| `approved` | Channel wrapper sends | `sending` | Record delivery attempt before network call. |
| `sending` | Probe reads back permalink or message id | `sent` | Record verified receipt. |
| `sending` | Timeout, error, or missing read-back receipt | `uncertain` | Record `uncertain` and raise one alarm. |

An outward record in `uncertain` MUST NEVER be replayed automatically. Only an operator MAY reconcile an `uncertain` record after checking the external channel.

## 7. Monitor Contract (`beat` and `tick`)

Every external reader, wrapper, or scheduled check reports health via `kit beat`. `kit tick` evaluates deadlines against an injectable clock.

### 7.1 States

| State | Meaning |
|---|---|
| `ok` | Last healthy beat arrived inside the deadline window. |
| `late` | Clock passed `last_ok_at + deadline` with no fresh `--ok` beat. |
| `failing` | One or more `--fail` beats arrived since the last `--ok` beat. |
| `needs-hands` | Condition requires human hands (pairing, keychain, firewall, payment). |

### 7.2 Commands

- `kit beat <name> --ok --count <N> --proof <proof>`: records a healthy check. An empty read (`--count 0`) is a healthy record and MUST keep state `ok`.
- `kit beat <name> --fail --reason <reason>`: records a failed read. Empty reads (`--ok --count 0`) and failed reads (`--fail`) MUST be distinct records (P5).
- `kit beat <name> --needs-hands --runbook <step>`: sets state `needs-hands` and stores the required manual step.
- `kit tick`: compares the current clock against all monitor deadlines, updates states, and emits due alarms.

### 7.3 Transitions and Alarm Rules

| From | Event | To | Output and side effects |
|---|---|---|---|
| `ok` | `--ok --count <N> --proof <p>` | `ok` | Update `last_ok_at` and cursor. Emit no alarm. |
| `ok` | `tick` passes deadline | `late` | Open failure episode. Emit exactly one alarm. |
| `late` | Subsequent `tick` | `late` | Increment repeat counter. Emit zero alarms. Wake zero models. |
| `ok` or `late` | `--fail` | `failing` | Open episode (if none active) and emit one alarm. |
| `failing` | Subsequent `--fail` beats | `failing` | Increment repeat counter. Emit zero alarms. Wake zero models. |
| Any | `--needs-hands --runbook <step>` | `needs-hands` | Attach runbook step. Stop retries and model wakes. Hold non-critical alarms until quiet hours end. |
| `late`, `failing`, or `needs-hands` | `--ok --count <N> --proof <p>` | `ok` | Close episode. Emit exactly one `recovered` line carrying the cursor/proof. |

After any tool upgrade, a canary read MUST succeed before the monitor records `ok`.

## 8. Runner Interface (6 Calls)

Every harness adapter MUST implement these six calls and pin its supported runner version.

| # | Call | Input | Output | Normative contract |
|---|---|---|---|---|
| 1 | `spawn` | Role spec, provider, model, option map, permission mode, labels (`role`, `spawned_by_role`, `scope`), prompt path | `session_id` | MUST reject unmapped provider options and attach all three labels. |
| 2 | `send` | `session_id`, rendered message text | delivery status | Delivers one message to a live session. |
| 3 | `list` | (none) | List of live sessions with labels | Used by `tick` and `doctor` to find vanished holders and untracked sessions. |
| 4 | `inspect` | `session_id` | Context size, turn health, pending prompt age, labels | Reports when a holder cannot take a turn or exceeds context budget. |
| 5 | `archive` | `session_id` | archive status | Retires a session. Invoked only by lifecycle or operator through the door. |
| 6 | `observe` | `cursor` | Events list, `next_cursor` | Emits turn failure, manual/out-of-band archive, permission prompt, unsupported model, and exit without report. |

Three adapters belong to the reference kit: `fake` (offline tests and drills), `paseo` (daemon CLI calls, labels, and events), and plain-CLI (for harnesses with no daemon).

## 9. Capability Declaration per Adapter

Each adapter MUST declare an enforcement level for every controlled verb: `spawn`, `send`, `report`, `rotate`, `archive`, and `gate`.

| Level | Meaning |
|---|---|
| `enforced` | Harness hook or boundary denies calls outside the kit door before execution and prints the valid kit command. |
| `detected` | Harness cannot block a bypass at call time. `kit tick` detects the out-of-band effect within one tick and raises one alarm. |
| `open` | Harness neither blocks nor reliably detects a bypass. |

Normative rules:

1. `kit doctor` MUST print the full verb-by-verb capability matrix (`enforced`, `detected`, or `open`) for the active adapter.
2. `kit doctor` MUST compare installed binary git SHA against repo HEAD and flag literal session ids. It MUST also report leases with no live holder, sessions with no lease, and owner-queue count and oldest item age.
3. The kit MUST claim only "code controls what passes the door". Documentation and CLI output MUST NOT claim full enforcement where any verb is `detected` or `open`.

## 10. Normative Principles (P1–P11)

| # | Requirement |
|---|---|
| P1 | Every address MUST be a `role-key`. The `session_id` MUST resolve at delivery only and MUST be stored nowhere else. A `session_id` as a target MUST fail to parse. |
| P2 | Orders MUST live in the ledger and role context in a state file. A new holder MUST start cold from both with nothing required from the old holder. |
| P3 | Authority MUST bind to a `role_key` and its `generation`. Any acknowledgement from a retired `generation` MUST fail. |
| P4 | Delivery, receipt, and outcome MUST be three separate records. Internal messages MUST deliver at-least-once with an `idempotency_key`. An external effect with no read-back receipt MUST stay `uncertain` and MUST NEVER be replayed automatically. |
| P5 | Silence MUST be treated as a failure. An empty read and a failed read MUST be distinct records. The monitor MUST emit one alarm per failure episode, route repeats to a counter, and wake zero models. |
| P6 | One door MUST govern each verb (`spawn`, `report`, `rotate`, `archive`). The door MUST read policy. Bypass calls MUST be denied where hooks exist and detected within one tick where none exist. |
| P7 | Spawn admission MUST check six gates before calling adapter `spawn`: `may_spawn` edge, pool allowed for `scope`, option map for provider, pool open, unattended permission preset, and work-in-progress limit. |
| P8 | Same policy, state, caller, command, and observations MUST yield the same decision. An adversarial drill MUST replay sequences with task text asking to redirect, spawn, permit, archive, and mute, and assert identical transitions. |
| P9 | The test and drill suite MUST refuse to run without a sandbox `$KIT_HOME` and a fake runner. |
| P10 | Every rule MUST exist once as data with a test. Prose MUST be generated from it. Each new mechanism MUST name the legacy mechanism it retires in the same change. |
| P11 | Done means merged, installed, and one drill passed on the installed binary. The binary MUST embed its git SHA, and `kit doctor` MUST compare it against repo HEAD. |

## 11. Code vs. Model Decision Boundary

Code owns all control-plane decisions. Four bounded task-plane decisions remain with models.

| # | Decision | Owner | Enforcement |
|---|---|---|---|
| 1 | Receiver of a report, question, or answer | CODE | `reply_to_role`, sender of referenced row, or one level up for `escalate`. |
| 2 | Provider, model, options, and permission mode | CODE | Roster maps each role to them. Builders and reviewers are separate roles. |
| 3 | Which role a delegated child gets | MODEL (bounded) | Model selects one role from the closed `may_spawn` set. |
| 4 | Whether to delegate, and brief content | MODEL (bounded) | Model plans task text. Code decides who runs it and where. |
| 5 | Answer a question or escalate it | MODEL (bounded) | Two outcomes only. Code fixes the receiver, excludes gates, and shows escalation count in `status`. |
| 6 | Accept a child's report | CODE first | Brief's done-when command runs first. Deeper review stays with reviewer role. Row state and archive are code. |
| 7 | When to rotate or archive, and who executes it | CODE | `tick` thresholds and operator commands. No session holds the verb. |
| 8 | Handoff content | CODE | Built from store, state file, and git. Optional bounded note from healthy old holder. |
| 9 | Tag owner items, group, close, re-send | CODE | Owner queue holds guard-matched gates and top-role escalations. Summary text optional. |
| 10 | Claim `ok`, `sent`, time, or count | CODE | Wrapper emits `beat` from exit code and read-back. CLI stamps time. |
| 11 | Gated action (merge, deploy, spend, outward send, credentials) | CODE | Guard matches command against authority table, denies it, and writes one owner item. |
| 12 | Which sessions receive a policy change | CODE | Filtered by `scope`. |
| 13 | Raise, repeat, escalate, or mute an alarm | CODE | Monitor state machine. |
| 14 | Claim "merged, so done" | CODE | `kit doctor` plus a passing drill on the installed copy. |
| 15 | Project of a free-text owner order | MODEL (bounded) | Model selects from a closed project set. Unknown names fail. Operator may pass `--project`. |

## 12. Limits the Kit Shows and Does Not Fix

| The kit does not | What the operator sees instead |
|---|---|
| Shrink the owner's queue or decide for the owner | `kit status` shows count, overdue count, oldest item, and 7-day trend. Spawn throttle activates at owner limit. Duplicate open questions fail by key. |
| Perform steps needing human hands (pair a phone, keychain, firewall, payment) | Monitor enters `needs-hands` with the runbook step. Retries and model wakes stop. Non-critical alarms wait until quiet hours end. |
| Absorb decision churn | One roster commit and one `events` row per policy change. `kit status` shows changes in the last 24 h. A `freeze` switch stops tooling deploys. |
| Judge an outward draft | Each draft binds to its source-thread revision and turns stale when the thread moves. The human decides the send. |
| Create capacity or shift work to another account | `pools` shows `closed until T`. Spawn exits non-zero with `T`. A disallowed provider stays disallowed during an outage. |
| Work around a safety classifier or answer a permission prompt | A denial or a prompt older than N minutes becomes one `BLOCKED` row to the caller's role carrying the exact call. |
| Isolate data across the host or between machines | Published list of enforced points and uncovered channels. The kit enforces `scope` only at spawn, delivery, and push. |
| Read external channels or act as the decisions UI | Readers and UI stay external. Each reader owes the monitor one `beat`. |
| Report its own host failure | Documented limit: a local monitor requires an independent observer to detect power loss. |
| Build itself with the fleet it runs | The fleet runs a tagged release, never the working tree. One PM and one builder work on the kit at a time. |

## 13. Approved Decisions (1–12)

The owner approved all twelve architecture decisions. Reopening any row requires an explicit owner decision.

| # | Question | Decision | Reason |
|---|---|---|---|
| 1 | Core language and store | Rust binary with compiled-in SQLite, grown from the private seed. | Static binary runs cleanly inside per-tool hooks with no Python venv to rot and reuses existing lock and isolation fixtures. |
| 2 | Home repository | Grow `claude-agent-roles` (public, MIT). | Keeps one public surface with the existing leak gate. "Claude only" becomes one preset. |
| 3 | Store file layout | One SQLite file per machine with a `scope` column on every row. | Top role reads across scopes while payloads stay in files so SQLite rows hold no client text. |
| 4 | Verbs a session may call | Address-free verbs only. | Naming a receiver is a model routing decision. Operator scripts retain `send --to-role` under an operator identity. |
| 5 | Report to a role with no live holder | Hold in that role's queue and emit one payload-free alarm. | Forwarding silently changes payload access and ownership at the moment ownership is uncertain. |
| 6 | Rotation authority and handoff | `tick` and operator only. Cold start is the only path. A healthy old holder MAY attach one bounded note without delaying rotation. | One cold-start path that works when the holder is dead removes separate rescue rotations. |
| 7 | Default topology | Topology-neutral kit. Small default preset (owner-facing role, Worker, Researcher). Six roles as a second preset. | Avoids forcing standing roles until the cold-start drill proves them. |
| 8 | Triage grouping and summaries | Code selects, groups, closes, and routes. Optional small-model text per group with raw view fallback. | Moves every triage decision to code while preserving optional summary text and failing safe to raw view. |
| 9 | Enforcement level in v0 | Hooks deny, `tick` detects, and each adapter declares per-verb `enforced`, `detected`, or `open`. | Separate OS users per subscription CLI carry high upfront cost, so honesty about open doors replaces false guarantees. |
| 10 | Owner queue behavior | Throttle new spawns at owner limit. Never refuse an item. | Refusing an item hides work and breaks the rule against failing by absence. |
| 11 | Work before kit code | Land pending fixes in existing tools and adopt SPEC field names (`spawned_by_role`, address-free `report`) first. | Closes active silent-failure and lost-id gaps immediately during the core binary build. |
| 12 | First build phase | Monitor (`C3`) shipped together with `SPEC.md` skeleton (`C1`), fake runner, and isolation guard. | Closes the highest-ranked silent-failure gap with zero dependencies while putting the sandbox guard in place before the first test. |
