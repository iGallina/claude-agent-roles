# rolekit Specification

Summary: This document specifies `rolekit`, a replicable, code-controlled multi-agent coordination kit and Owner Desk. Code decides routing, door classification, spawns, leases, lifecycle transitions, permissions, liveness states, and alarms over one local SQLite store. A model writes task content and calls address-free verbs.

**`rolekit` is one Rust CLI binary that acts as the single door over one local SQLite store.** A role is a state file plus a queue, and a session is only a temporary visit to that role. Two tools share this specification, envelope, and store: the core coordination kit (components C1 through C14) and the Owner Desk (`rolekit desk`, built last in Phase 5).

## Field names

This table is the single source for every name that code shares. A builder MUST copy these names exactly. This table wins over any other text in this repository.

| Group | Name | Values and rule |
|---|---|---|
| Home | `ROLEKIT_HOME` | Environment variable that holds the store and payload files. When it is unset, every command exits non-zero. |
| Exit codes | `0`, `2`, `1` | `0` = accepted. `2` = refused by a rule (the refusal names the rule and the valid command). `1` = any other error. |
| Time | `*_at`, `*_until` | UTC, RFC 3339 text (`2026-01-31T12:00:00Z`), stamped by the CLI clock. `tick --now <time>` injects the clock. |
| Role key | `role_key` | Column and field name for a role key (grammar: Section 3). Examples: `cos`, `pm+checkout`. |
| Lease | `role_key`, `generation`, `state`, `holder_session_id`, `spawned_by_role`, `reply_to_role`, `scope` | `state` is one of `vacant`, `active`, `rotating`, `retired`. `generation` is an integer that grows by 1 on each bind. `holder_session_id` exists only in `leases`. |
| Envelope | `id`, `idempotency_key`, `kind`, `from_role`, `to_role`, `reply_to_role`, `spawned_by_role`, `scope`, `generation`, `origin`, `door`, `decided`, `status`, `payload_path`, `due_at`, `created_at` | One row of `messages`. `generation` is the lease generation of the sender. `door` and `decided` are null on a row that is not an `ask`. |
| Envelope `kind` | `report`, `ask`, `answer`, `escalate`, `delegate`, `stopped-no-report`, `alarm` | Closed set. |
| Envelope `status` | `queued`, `delivered`, `acked`, `closed` | Internal message. |
| Outward `status` | `pending_approval`, `approved`, `sending`, `sent`, `uncertain` | Outward send. `uncertain` never replays. |
| Report state | `DONE`, `BLOCKED`, `PARTIAL` | Argument of `report --status`. |
| Origin | `origin{who, at, verbatim, source}` | Immutable. `who` = principal. `at` = time the principal wrote the text. `verbatim` = the exact text, never translated. `source` = stable reference to where the text came from. |
| Ask option | `{label, effect, undo}` plus `recommended` | `effect` is one effector id from the door table. `undo` is the command that reverses the effect, or null. `recommended` is the index of the default option. |
| Door | `door` | `two-way` or `one-way`. Lowercase, with a hyphen. No other value. |
| Ask response | `PROCEED`, `WAIT <key>` | First line of `ask` stdout. `<key>` is `ASK-<id>`, where `<id>` is the envelope `id` of the `ask` row. |
| Decided | `decided{rule, undo, override_until}` | Written by code on a `two-way` ask. `rule` = id of the door-table row that decided. `undo` = the undo command of the recommended option. `override_until` = `created_at` + 24 hours by default. |
| Effector ids, `two-way` | `read`, `spawn-researcher`, `spawn-worker`, `worktree-write`, `push-unprotected`, `draft-pr`, `sandbox-test`, `internal-choice`, `job-pause`, `archive-ephemeral`, `docs-write`, `report` | Rows of the door table (Section 7.3). Each is `two-way` only inside its sandbox. |
| Effector ids, `one-way` | `outward-send`, `protected-merge`, `deploy`, `destructive-delete`, `spend`, `credentials`, `client-write`, `scope-cross`, `strategy-change`, `owner-fact`, `unknown` | `unknown` is the result for any effector that the table does not list. |
| Door counter | `false_one_way` | Count of `unknown` results that the operator later marked reversible. |
| Monitor state | `ok`, `late`, `failing`, `needs-hands` | Column `monitors.state`. |
| Beat kind | `ok`, `fail`, `needs-hands` | Column `monitors.last_beat_kind`. Flags: `--ok --count <N> --proof <p>`, `--fail --reason <r>`, `--needs-hands --runbook <step>`. |
| Monitor columns | `name`, `scope`, `interval_secs`, `late_after`, `state`, `last_ok_at`, `last_beat_at`, `last_beat_kind`, `last_count`, `last_proof`, `episode_id`, `repeat_count`, `runbook_step`, `canary_required`, `updated_at` | Table `monitors`. |
| Event kind | `beat_ok`, `beat_fail`, `needs_hands`, `alarm_raised`, `alarm_suppressed`, `recovered`, `refused` | Column `events.kind`. Later phases add kinds. They never rename these. |
| Monitor output | `ALARM <name> <state>`, `RECOVERED <name> <proof>` | One line of `tick` or `beat` stdout for each episode start and each episode end. |
| Session labels | `role`, `spawned_by_role`, `scope` | The adapter attaches all three at `spawn`. |
| Capability level | `enforced`, `detected`, `open` | One level for each verb: `spawn`, `send`, `report`, `rotate`, `archive`, `gate`. |
| Tables | `roster`, `leases`, `messages`, `monitors`, `pools`, `events`, `desk_items` | One SQLite file under `ROLEKIT_HOME`. Each row of each table except `roster` has a non-empty `scope`. |

## 1. Conventions

The key words `MUST`, `MUST NOT`, `SHOULD`, `SHOULD NOT`, and `MAY` in this document follow RFC 2119 and RFC 8174.

| Term | Meaning |
|---|---|
| `rolekit` | Single Rust CLI binary that enforces this specification. |
| Role | Durable responsibility defined in the roster, identified by a `role-key`. |
| Session | One live execution instance of a model harness, identified by an adapter `session_id`. |
| Holder | Single session that currently owns a role's active lease. |
| Operator | Human owner or an operator script acting under an operator identity. |
| Adapter | Module implementing the six-call runner interface for a concrete harness or test fake. |
| Door | Code-computed reversibility class (`two-way` or `one-way`) derived from a closed effector table. |
| Owner Desk | Single controlled path (`rolekit desk`) for items that require the human owner. |

## 2. Normative Rules (R1–R8)

Every component of `rolekit` enforces these eight numbered rules.

| # | Tag | Normative requirement |
|---|---|---|
| R1 | `CODE` | Every address MUST be a `role-key`. A `session_id` as target MUST fail to parse. Session verbs (`report`, `ask`, `answer`, `escalate`) carry no receiver argument. Code routes by `spawned_by_role` and `reply_to_role`. |
| R2 | `CODE` | Door classifier: `ask` options MUST name an effect from the closed action-kind table. Code computes the door from the effectors. Two-way returns `PROCEED` immediately in the same turn, writes `decided{rule, undo, override_until}`, and adds one line to "Decided without you". One-way returns `WAIT <key>`, records resumable state so the asker takes other work, and NEVER auto-applies. Unknown effector defaults to one-way and increments the miss counter. Pure-judgment topic labeling uses bounded `MODEL` input that MAY raise a door to one-way and MUST NEVER lower it. |
| R3 | `CODE` | Reversible by construction: two-way actions MUST run only inside a sandbox that provides an undo (worktree or branch, draft, staging, soft delete, paused schedule). Missing sandbox forces the door to one-way. |
| R4 | `CODE` | Origin verbatim: code MUST copy an immutable `origin{who, at, verbatim, source}` record into every child brief and message. An owner approval travels as its `origin` row so the executing session checks it directly instead of refusing a relay. |
| R5 | `CODE` | Silence is a failure: every reader and scheduled job MUST call `rolekit beat`. The monitor emits one alarm per failure episode, routes repeats to a counter, and wakes zero models. |
| R6 | `CODE` | Lifecycle by code only: only `rolekit tick` and the operator MAY rotate or archive a lease. Rotation cold-starts from the ledger and role state file. The closer MUST NEVER archive a live lease holder. Active children MUST be listed before archiving a parent. |
| R7 | `CODE` | One door per verb: spawn admission MUST check `may_spawn` (which also enforces the depth limit), scope/pool compatibility, provider-model option map, pool open state, unattended permission preset, and work-in-progress (WIP) limit. |
| R8 | `CODE` | Single source of truth: every rule MUST exist once as data with a test. Prose is generated from data. Each new mechanism MUST name the legacy mechanism it retires in the same change. |

## 3. Role-Key Grammar

Every address in commands, store rows, adapter labels, and briefs MUST be a `role-key` (R1). A `session_id` MUST NOT parse as a `role-key`.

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
6. `rolekit` MUST resolve a `session_id` from `leases` only at adapter call time and MUST store `session_id` nowhere else.

## 4. Store and Scope Model

`rolekit` MUST use one local SQLite database per machine under `$ROLEKIT_HOME`.

| Table | Purpose |
|---|---|
| `roster` | Role definitions, `may_spawn` edges, pool rules, door-table overrides, and lifecycle thresholds loaded from git-tracked config or presets. |
| `leases` | Role-to-holder bindings with unique active `role_key` and monotonic `generation`. |
| `messages` | Ledger rows for deliveries, receipts, outcomes, `origin` records, `decided` records, and outward send states. |
| `monitors` | Registered liveness checks, deadlines, current state, episode id, and repeat counters. |
| `pools` | Provider and account capacity state, open/closed timestamps, and scope allowances. |
| `events` | Append-only audit log written by the door for every state transition, refusal, and policy change. |
| `desk_items` | Phase 5 Owner Desk tickets, dedupe keys, filter evidence, and advisor shadow records. |

Scope rules:

1. Every operational row in `leases`, `messages`, `monitors`, `pools`, `events`, and `desk_items` MUST carry a non-empty `scope` column.
2. The door MUST check `scope` compatibility before every spawn and every message delivery.
3. Message payloads MUST remain in files referenced by `payload_path`. SQLite rows MUST NOT hold client text inline.
4. When `$ROLEKIT_HOME` is unset, test and drill invocations MUST exit non-zero (P9).

## 5. Message Envelope and Verbs

### 5.1 Envelope Fields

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
| `generation` | integer | Lease `generation` of the sender or acknowledging holder. |
| `origin` | object | Immutable `origin{who, at, verbatim, source}` record copied by code (Section 6). |
| `decided` | object or null | Door-classifier output `decided{rule, undo, override_until}` for two-way `ask` rows (Section 7). |
| `status` | enum | Current state in the message state machine (Section 9). |
| `payload_path` | string or null | File path to message content, or null for payload-free alarms. |
| `due_at` | timestamp or null | Optional UTC deadline for `ask` and `escalate` rows. |
| `created_at` | timestamp | UTC timestamp stamped by the CLI clock. |

### 5.2 Session Verbs vs. Operator Verbs

Agent sessions MUST call address-free verbs only (R1). A session MUST NOT name a receiver.

| Verb | Caller | Receiver computed by code |
|---|---|---|
| `rolekit report --status <STATE> [--payload <PATH>]` | Session | `reply_to_role` of the caller's spawn. |
| `rolekit ask --options <JSON_PATH> [--due <DURATION>]` | Session | Evaluated by the door classifier (Section 7). One-way routes to `reply_to_role` or owner desk. |
| `rolekit answer --id <MSG_ID> --payload <PATH>` | Session | `from_role` of `<MSG_ID>`. |
| `rolekit escalate --payload <PATH>` | Session | One level up in the roster hierarchy. |
| `rolekit delegate --role <ROLE_KEY> --payload <PATH>` | Session | `<ROLE_KEY>`, checked against `may_spawn` and R7. |
| `rolekit pending` | Session | Reads unacknowledged rows addressed to caller's `role_key`. |
| `rolekit ack --id <MSG_ID>` | Session | Acknowledges `<MSG_ID>` if caller matches active `generation`. |
| `rolekit send --to-role <ROLE_KEY> --payload <PATH>` | Operator only | `<ROLE_KEY>`. Refused for agent session identities. |

## 6. Origin

Every human instruction and owner approval MUST preserve its original wording verbatim across every hop (R4).

### 6.1 Origin Record

| Field | Type | Normative rule |
|---|---|---|
| `who` | string | Principal identity that issued the original order or approval (for example `owner` or a verified operator identity). |
| `at` | timestamp | UTC timestamp when the principal issued the text. |
| `verbatim` | string | Exact, unedited text issued by `who`, preserving original language and phrasing. |
| `source` | string | Stable provenance reference (for example channel message id, desk key, or CLI command log id). |

### 6.2 Propagation and Approval Rules

1. Code MUST treat `origin` as immutable after creation. No verb MAY edit, translate, or summarize the `origin` fields in place.
2. When a role delegates or spawns a child, `rolekit` MUST copy `origin{who, at, verbatim, source}` verbatim into the child brief metadata and every descendant message envelope.
3. A model MAY attach a summary or task plan beside `origin`, and MUST NEVER replace `origin` with prose written in the owner's voice.
4. When the owner approves a one-way gate, `rolekit` stores the approval as an `origin` row bound to the exact action payload hash and source revision.
5. The executing session reads the `origin` row directly from its own ledger row (hop count at most 2 from owner approval to executing worker). The worker verifies the `origin` record instead of refusing a relayed approval.

## 7. Door Classifier

General reversibility of arbitrary actions is undecidable, so `rolekit` never asks code to prove world reversibility. Code classifies a finite set of effectors, enforces reversibility by construction through sandboxes (R3), and bounds pure-judgment topics with a closed registry (R2).

### 7.1 Classification Rules

1. Every `ask` option MUST use structured data: `{label, effect, undo}`, plus one `recommended` option index. `effect` MUST be a command or action kind from the closed door table, never free prose.
2. Code computes the `door` (`two-way` or `one-way`) from the effectors invoked by the recommended option via `rolekit check <verb> <args>`.
3. Reversibility by construction (R3): a two-way action MUST run only inside a sandbox that provides an undo (worktree or non-protected branch, draft, staging environment, soft delete or trash, paused schedule). If the required sandbox is absent, code MUST classify the door as `one-way`.
4. Fail closed: any unknown effector MUST classify as `one-way`. Code MUST increment a `false_one_way` counter when the operator later classifies it as reversible so the closed table grows from measured misses.
5. Monotonicity: a model MAY raise a door from `two-way` to `one-way` and MUST NEVER lower a `one-way` door to `two-way`.
6. Pure-judgment questions (no effector: strategy, client relations, taste, owner-only facts) use a bounded `MODEL` label drawn from the closed registry. The default routes with `WAIT` to the owner role (Project Manager or Account Manager), not the human owner. Only registry topics reach the Owner Desk.

### 7.2 Outcomes (`PROCEED` vs. `WAIT`)

| Computed door | CLI response | Normative behavior |
|---|---|---|
| `two-way` | `PROCEED` | Returned immediately. Asker executes the recommended option in the same turn with zero wait. Code records `decided{rule, undo, override_until}` (default `override_until` = 24 hours) and writes one line to "Decided without you". The `override_until` window bounds how long the undo stays offered. |
| `one-way` | `WAIT <key>` | Returned with a tracking key. Asker records resumable state and switches to other work. The item enters the owner lane and MUST NEVER auto-apply past due. |

No live answerer rule: if a `WAIT` row sees no state change after timeout `T` (default 15 minutes during working hours), `rolekit tick` escalates the row to the next role key in the hierarchy and emits one alarm on a one-way `ask` (R5).

### 7.3 Closed Action-Kind Table

This table lives as versioned data with one test per row (R8).

| Action kind | Door | Required sandbox / condition |
|---|---|---|
| Read-only query or file inspection | `two-way` | Inside allowed `scope` |
| Spawn a Researcher inside scope and open pool | `two-way` | Read-only preset, valid `may_spawn` |
| Spawn a Task Worker inside an approved task | `two-way` | Dedicated worktree, valid `may_spawn` and WIP limit |
| Edit, commit, or create a branch in own worktree | `two-way` | Isolated worktree, non-protected branch |
| Push a non-protected branch or open a draft PR | `two-way` | Non-protected branch, draft state |
| Run tests in a sandbox home | `two-way` | `$ROLEKIT_HOME` sandbox and fake runner (P9) |
| Choose between internal designs inside approved scope | `two-way` | Within allowed model map and task scope |
| Pause, retry, or resume own scheduled job | `two-way` | Reversible schedule state, no deletion |
| Archive a finished non-role ephemeral session | `two-way` | Through lifecycle door after report accepted |
| Update docs, plans, or state files in own repo | `two-way` | Non-protected branch in worktree |
| Address-free `report` to parent role | `two-way` | Active holder lease |
| Outward send to a person or shared external system | `one-way` | Always waits for owner approval of exact text |
| Merge or push to a protected branch | `one-way` | Always waits for owner or gate rule |
| Deploy, production data write, or schema migration | `one-way` | Always waits |
| Destructive deletion without backup (`rm` outside worktree, force push, `branch -D`, drop) | `one-way` | Always waits |
| Spend, paid usage increase, or new subscription | `one-way` | Always waits |
| Credentials, keychain, hooks, allow-lists, system daemons, `sudo` | `one-way` | Always waits |
| Write to a client host or client system, or cross a scope/pool boundary | `one-way` | Always waits (scope crossing denied at door) |
| Strategy registry change (priorities, start/stop project, pricing, roster, authority table) | `one-way` | Always waits |
| Owner-only fact or taste judgment | `one-way` | Always waits (requires proof lookup was tried) |
| Unknown or unmapped effector | `one-way` | Fail closed, increment miss counter |

### 7.4 Layer 2: Harness Permission Presets

A ledger rule alone does not prevent interactive harness permission prompts. Role permission presets MUST be generated from the same closed door table (R7, R8) so two-way commands inside a role's sandbox run without prompting. Any permission prompt still open past `N` minutes MUST produce one `BLOCKED` row to the caller's `reply_to_role` carrying the exact command call.

## 8. Lease State Machine

At most one `active` lease MAY exist per `role_key`. Every bind or rotation MUST increment `generation` by 1 under a store write lock.

| State | Meaning |
|---|---|
| `vacant` | No live holder holds the role. Queue items wait in storage. |
| `active` | One live session holds the role at `generation = G`. |
| `rotating` | Replacement is in progress under lock. |
| `retired` | Previous holder ended. Any call with its `generation` is stale. |

### 8.1 Transitions

| From | Trigger | To | Normative behavior |
|---|---|---|---|
| `vacant` | `bind` (spawn or assign) | `active` | Increment `generation`. Store `holder_session_id`, `spawned_by_role`, `reply_to_role`, and `scope`. |
| `active` | `tick` or operator `rotate` | `rotating` then `active` | Acquire write lock so concurrent rotations produce exactly one holder. Cold start is the only path. A healthy old holder MAY attach one bounded note, and rotation MUST NOT wait for it. Retire old holder with zero required calls to it. Bind new holder with `generation + 1`. |
| `active` | `tick` or operator `archive` | `retired` | List active child leases before archiving. Call adapter `archive`. Record `events` row. |
| `active` | `tick` detects missing session or out-of-band archive | `vacant` | Raise one alarm within that tick. For perennial roles, lifecycle MAY spawn a cold-start replacement. |

### 8.2 Lease Invariants

1. Any `ack`, `report`, or mutating call with `generation < current_generation` or from a `retired` holder MUST fail with a non-zero exit code (P3).
2. `rolekit rotate` and `rolekit archive` called under a session identity MUST exit non-zero (R6). Only `rolekit tick` and the operator MAY rotate or archive.
3. The lifecycle closer MUST NEVER archive a session that holds an `active` lease unless triggered by an explicit rotation or valid archive transition (R6).
4. Pending messages addressed to a role during rotation MUST deliver to the new holder (`generation + 1`) and MUST NOT wake the retired holder.

## 9. Message State Machine

Delivery, receipt, and outcome MUST be recorded as three separate facts (P4).

| Record | Internal message | Outward send |
|---|---|---|
| Delivery | Adapter `send` succeeded for active holder `generation`. | Channel send request submitted. |
| Receipt | Live holder called `rolekit ack` with matching `generation`. | Channel probe read back permalink or message id. |
| Outcome | Work accepted, question answered, or escalation closed. | Item closed with verified receipt link. |

### 9.1 Internal Messages

| From | Trigger | To | Normative behavior |
|---|---|---|---|
| (new) | Enqueue with `idempotency_key` | `queued` | Atomic insert. Duplicate `idempotency_key` returns existing row. |
| `queued` | `deliver` with `active` lease | `delivered` | Resolve `holder_session_id` from `leases`, call adapter `send`, record delivery. Crash after enqueue and restart twice MUST yield one delivery. |
| `queued` | `deliver` with no live holder | `queued` | Hold in target role's queue and emit one payload-free alarm. MUST NOT forward to another role. |
| `delivered` | `ack` from active `generation` | `acked` | Record receipt. Stale `generation` MUST fail. |
| `delivered` | `tick` passes `due_at` on `ask` | `delivered` | Raise one alarm per overdue episode. |
| `acked` | Outcome recorded (done-when check or `answer`) | `closed` | Record outcome and close row. |

When a child session stops without calling `rolekit report`, lifecycle MUST insert one `stopped-no-report` row addressed to `reply_to_role`.

### 9.2 Outward Sends

| From | Trigger | To | Normative behavior |
|---|---|---|---|
| `pending_approval` | Owner approves exact text | `approved` | Bind approval as an `origin` row to exact payload hash and source-thread revision. |
| `approved` | Channel wrapper sends | `sending` | Record delivery attempt before network call. |
| `sending` | Probe reads back permalink or message id | `sent` | Record verified receipt. |
| `sending` | Timeout, error, or missing read-back receipt | `uncertain` | Record `uncertain` and raise one alarm. |

An outward record in `uncertain` MUST NEVER be replayed automatically. Only an operator MAY reconcile an `uncertain` record after checking the external channel.

## 10. Monitor Contract (`beat` and `tick`)

Every external reader, wrapper, or scheduled check reports health via `rolekit beat` (R5). `rolekit tick` evaluates deadlines against an injectable clock.

### 10.1 States

| State | Meaning |
|---|---|
| `ok` | Last healthy beat arrived inside the deadline window. |
| `late` | Clock passed `last_ok_at + deadline` with no fresh `--ok` beat. |
| `failing` | One or more `--fail` beats arrived since the last `--ok` beat. |
| `needs-hands` | Condition requires human hands (pairing, keychain, firewall, payment). |

### 10.2 Commands

- `rolekit beat <name> --ok --count <N> --proof <proof>`: records a healthy check. An empty read (`--count 0`) is a healthy record and MUST keep state `ok`.
- `rolekit beat <name> --fail --reason <reason>`: records a failed read. Empty reads (`--ok --count 0`) and failed reads (`--fail`) MUST be distinct records (P5).
- `rolekit beat <name> --needs-hands --runbook <step>`: sets state `needs-hands` and stores the required manual step.
- `rolekit tick`: compares the current clock against all monitor deadlines, updates states, and emits due alarms.

### 10.3 Transitions and Alarm Rules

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

## 11. Owner Desk

> Status: Owner Desk is a Phase 5 deliverable and builds last. The desk council may still change details of this section before Phase 5 implementation starts.

The Owner Desk (`rolekit desk ...`) is the single controlled path from agents to the human owner. It runs as a separate module with separate drills and depends on the ledger (Section 9) and door classifier (Section 7).

### 11.1 Typed Executor

1. Execution MUST run through registered action templates only. Arbitrary shell commands are forbidden.
2. Every execution carries an `idempotency_key` and checks source `revision` and `policy_version` at commit time.
3. Worst-case cost and the template's `undo` action MUST be reserved in the same transaction as execution.
4. When the owner overrides a resolved item, code MUST verify the inverse action before dispatching the new answer.
5. A failed inverse MUST freeze all dependent items and open exactly one recovery item for the owner.

### 11.2 Admission, Dedupe, and Caps

| Control | Normative rule |
|---|---|
| Authorized creators | Only the top role (Chief of Staff), Account Managers, and code guards MAY create desk items. |
| Justification required | Every create MUST reference an `origin_order_id` (no unrequested work creates a ticket) or a code-recorded trigger plus a live waiter. |
| Dedupe key | Unique constraint over `scope + project + controlled_decision_kind + stable_subject + decision_epoch`. Code MUST NOT merge items on title similarity. |
| Closed-key cooldown | Re-asking a closed dedupe key MUST fail for 7 days unless the source revision changed. |
| Rate and volume caps | Caps apply per role, per project, and per burst window. Every refusal is logged to `events`. |
| Overflow behavior | Overflow queues items and throttles new spawns. The desk MUST NEVER hide or silently drop a valid item (Decision 10). |

### 11.3 Inflow Ceiling

Code computes the daily inflow ceiling from measured throughput:

```text
inflow_ceiling = measured_owner_desk_throughput / owner_share
```

The starting default is `3/day / 0.30 = 10/day`. `rolekit status` MUST compare `reached_owner_7d` against `closed_by_owner_7d`. Exceeding the inflow ceiling trips the spawn throttle until inflow returns below ceiling.

### 11.4 Code-Checkable Filter and Counters

An item MAY reach the human owner only when code verifies registry evidence for one of two categories:

1. `hands`: a physical or manual step that only human hands can perform (phone pairing, keychain unlock, hardware token, firewall prompt, payment confirmation).
2. `his-by-nature`: a one-way door from R2's closed table, money or spend, an outward send in the owner's name, client relations, a strategy registry change, or an owner-only fact accompanied by proof that the lookup was tried.

Two paired counters measure filter quality so hiding items cannot improve the score:

| Counter | Definition |
|---|---|
| `defects` | Items that reached the owner and failed the filter check. |
| `misses` | Items resolved without the owner that the owner later overrode. |

### 11.5 Advisor Promotion

An optional advisor automates eligible slices (`project x decision_class`) under strict statistical gates:

1. Every slice MUST start in `shadow` mode until at least 20 consecutive or trailing tickets reach at least 95% agreement with the owner.
2. Code MUST auto-revert a promoted slice to `shadow` if overrides exceed 5% over the last 20 tickets or reach 2 consecutive overrides.
3. Rules that tighten automation (more items wait for owner) apply immediately. Rules that widen automation require explicit owner approval.
4. Model self-reported confidence MUST NEVER act as a promotion or execution gate.
5. The advisor MUST NEVER write its own `undo` action. Every `undo` MUST come strictly from the registered action template.

### 11.6 Ticket Fields

| Field | Owner (`CODE` or `MODEL`) | Normative rule |
|---|---|---|
| `key` | `CODE` | Reuses an external issue key (for example `EXT-101`) when one exists, otherwise assigns monotonic `DESK-n`. |
| `scope` | `CODE` | Non-empty security scope checked on every read and write. |
| `project` | `CODE` | Validated against the closed project set. |
| `dedupe_key` | `CODE` | Unique key defined in Section 11.2. |
| `door` | `CODE` | Computed by the door classifier (Section 7). |
| `priority` | `CODE` | Computed ordering weight. |
| `due_at` | `CODE` | Optional UTC deadline from source or trigger. |
| `latest_safe_answer_at` | `CODE` | Computed as `due_at - execution_lead`. |
| `assignee` | `CODE` | Owner or owning role key. |
| `reporter` | `CODE` | `role-key` of the reporting role. |
| `created_at` / `updated_at` | `CODE` | UTC timestamps stamped by the CLI clock. |
| `title` | `MODEL` | Short decision headline drafted by the reporting role. |
| `description` | `MODEL` | SMART description carrying context and exact stakes. |
| `options` | `MODEL` | Structured options with the recommended default marked and effector fields populated. |
| `labels` / `notes` / `links` | `MODEL` / `CODE` | Metadata, references, and links to source threads or artifacts. |
| `est_minutes` | `MODEL` / `CODE` | Estimated human time required for `hands` items. |

### 11.7 Owner View and Expiry

1. The owner view orders open items by `latest_safe_answer_at`, reserves one slot for the oldest open item, and packs `hands` items into a bounded time box.
2. Non-urgent delivery batches twice per day and respects configured quiet hours.
3. Projections render the interactive decisions UI (button actions) and one generated `desk.md` file replacing hand-maintained owner lists.
4. Mootness probes automatically close items whose source issue or thread resolved.
5. Items involving money or an external due date MUST NEVER expire automatically.

### 11.8 Chat-Door Check, Silent Under-Escalation Audit, and Client Boundary

| Risk | Normative control |
|---|---|
| Chat door | A turn-end check converts or refuses any question addressed to the owner outside `rolekit desk`. An answer the owner gives inside any session binds to the open desk item and delivers to every waiter. |
| Silent under-escalation | Code logs every refused create, cap hit, and parent-answered `ask` to `events`. A weekly random sample is audited. An alarm fires when a role's escalation rate drops far below its baseline. |
| Client boundary | Client text lives in storage owned by its `scope`. Agents reach it only through the scoped CLI. Direct file access to an aggregate store is a release blocker. A drill reads all desk views as a `client-b` reader and asserts zero `client-a` text appears. |

## 12. Runner Interface (6 Calls) and Adapter Capabilities

### 12.1 Six-Call Runner Interface

Every harness adapter MUST implement these six calls and pin its supported runner version.

| # | Call | Input | Output | Normative contract |
|---|---|---|---|---|
| 1 | `spawn` | Role spec, provider, model, option map, permission mode, labels (`role`, `spawned_by_role`, `scope`), prompt path | `session_id` | MUST reject unmapped provider options and attach all three labels. |
| 2 | `send` | `session_id`, rendered message text | delivery status | Delivers one message to a live session. |
| 3 | `list` | (none) | List of live sessions with labels | Used by `tick` and `doctor` to find vanished holders and untracked sessions. |
| 4 | `inspect` | `session_id` | Context size, turn health, pending prompt age, labels | Reports when a holder cannot take a turn or exceeds context budget. |
| 5 | `archive` | `session_id` | archive status | Retires a session. Invoked only by lifecycle or operator through the door. |
| 6 | `observe` | `cursor` | Events list, `next_cursor` | Emits turn failure, manual/out-of-band archive, permission prompt, unsupported model, and exit without report. |

Three adapters ship with the reference kit: `fake` (offline tests and drills), `paseo` (daemon CLI calls, labels, and events), and plain-CLI (for harnesses with no daemon).

### 12.2 Capability Declaration per Adapter

Each adapter MUST declare an enforcement level for every controlled verb: `spawn`, `send`, `report`, `rotate`, `archive`, and `gate`.

| Level | Meaning |
|---|---|
| `enforced` | Harness hook or boundary denies calls outside the `rolekit` door before execution and prints the valid `rolekit` command. |
| `detected` | Harness cannot block a bypass at call time. `rolekit tick` detects the out-of-band effect within one tick and raises one alarm. |
| `open` | Harness neither blocks nor reliably detects a bypass. |

Normative rules:

1. `rolekit doctor` MUST print the full verb-by-verb capability matrix (`enforced`, `detected`, or `open`) for the active adapter.
2. `rolekit doctor` MUST compare installed binary git SHA against repo HEAD and flag literal session ids. It MUST also report leases with no live holder, sessions with no lease, and owner-desk count and oldest item age.
3. `rolekit` MUST claim only "code controls what passes the door". Documentation and CLI output MUST NOT claim full enforcement where any verb is `detected` or `open`.

## 13. Supporting Principles (P1–P11) and Code vs. Model Boundary

### 13.1 Supporting Engineering Principles (P1–P11)

| # | Requirement | Maps to |
|---|---|---|
| P1 | Every address MUST be a `role-key`. `session_id` resolves at delivery only and is stored nowhere else. | R1 |
| P2 | Orders live in the ledger and role context in a state file. Cold start needs nothing from the old holder. | R6 |
| P3 | Authority binds to `role_key` and `generation`. Stale acknowledgements MUST fail. | R6 |
| P4 | Delivery, receipt, and outcome are three records. Internal delivery is at-least-once by `idempotency_key`. Outward `uncertain` never auto-replays. | R2, R4 |
| P5 | Silence is a failure. Empty read and failed read are distinct records. One alarm per episode, zero model wakes on repeats. | R5 |
| P6 | One door governs each verb (`spawn`, `report`, `rotate`, `archive`). Bypasses denied where hooks exist and detected in one tick otherwise. | R7 |
| P7 | Spawn admission checks all six gates (`may_spawn`, scope/pool, provider option map, pool open, unattended preset, WIP limit). | R7 |
| P8 | Same policy, state, caller, command, and observations MUST yield the same decision. Adversarial drill replays task text asking to redirect, spawn, permit, archive, and mute, asserting identical transitions. | R1, R2 |
| P9 | The test and drill suite MUST refuse to run without a sandbox `$ROLEKIT_HOME` and the fake runner. | R3 |
| P10 | Every rule exists once as data with a test. Prose is generated from it. New mechanisms retire old ones in the same change. | R8 |
| P11 | Done means merged, installed, and one drill passed on the installed binary. The binary embeds its git SHA and `rolekit doctor` checks it against repo HEAD. | R8 |

### 13.2 Code vs. Model Decision Boundary

Code owns all control-plane decisions. Bounded task-plane decisions remain with models.

| # | Decision | Owner | Enforcement |
|---|---|---|---|
| 1 | Receiver of a report, question, or answer | `CODE` | `reply_to_role`, sender of referenced row, or one level up for `escalate`. |
| 2 | Door classification (`PROCEED` vs. `WAIT`) | `CODE` | Closed effector table plus sandbox check. Model MAY only raise, never lower. |
| 3 | Provider, model, options, and permission mode | `CODE` | Roster maps each role to them. Builders and reviewers are separate roles. |
| 4 | Which role a delegated child gets | `MODEL` (bounded) | Model selects one role from the closed `may_spawn` set. |
| 5 | Whether to delegate, and brief content | `MODEL` (bounded) | Model plans task text while code copies `origin` verbatim and controls target/pool. |
| 6 | Answer a question, label a pure-judgment topic, or escalate | `MODEL` (bounded) | Closed topic registry, fixed receiver, gates excluded, escalation count shown in `status`. |
| 7 | Accept a child's report | `CODE` first | Brief's done-when command runs first. Deeper review stays with reviewer role. Row state and archive are code. |
| 8 | When to rotate or archive, and who executes it | `CODE` | `tick` thresholds and operator commands. No session holds the verb. |
| 9 | Handoff content | `CODE` | Built from store, state file, `origin`, and git. Optional bounded note from healthy old holder. |
| 10 | Owner Desk admission, dedupe, filtering, grouping, and caps | `CODE` | Code validates evidence, dedupe key, and caps. Model drafts ticket text and optional group summaries. |
| 11 | Claim `ok`, `sent`, time, or count | `CODE` | Wrapper emits `beat` from exit code and read-back. CLI stamps time. |
| 12 | Gated action (merge, deploy, spend, outward send, credentials) | `CODE` | Guard matches command against door table, denies it, and opens one `WAIT` / desk item. |
| 13 | Which sessions receive a policy change | `CODE` | Filtered by `scope`. |
| 14 | Raise, repeat, escalate, or mute an alarm | `CODE` | Monitor state machine. |
| 15 | Claim "merged, so done" | `CODE` | `rolekit doctor` plus a passing drill on the installed copy. |
| 16 | Project of a free-text owner order | `MODEL` (bounded) | Model selects from a closed project set. Unknown names fail. Operator MAY pass `--project`. |

## 14. Limits `rolekit` Shows and Does Not Fix

| `rolekit` does not | What the operator sees instead |
|---|---|
| Decide pure strategy or owner-only facts for the owner | `rolekit status` shows desk count, overdue count, oldest item, `reached_owner_7d` vs. `closed_by_owner_7d`, defects, and misses. Spawn throttle activates above ceiling. |
| Perform steps needing human hands (pair a phone, keychain, firewall, payment) | Monitor enters `needs-hands` with the runbook step. Retries and model wakes stop. Non-critical alarms wait until quiet hours end. |
| Absorb decision churn | One roster commit and one `events` row per policy change. `rolekit status` shows changes in the last 24 h. A `freeze` switch stops tooling deploys. |
| Judge an outward draft | Each draft binds to its source-thread revision and turns stale when the thread moves. The owner decides the send. |
| Create capacity or shift work to another account | `pools` shows `closed until T`. Spawn exits non-zero with `T`. A disallowed provider stays disallowed during an outage. |
| Work around a safety classifier or answer a one-way permission prompt | A denial or a prompt older than N minutes becomes one `BLOCKED` row to the caller's role carrying the exact call. |
| Isolate data across the host OS or between machines | Published list of enforced points and uncovered channels. `rolekit` enforces `scope` at spawn, delivery, desk views, and push. |
| Read external channels or act as the interactive UI | Readers and UI stay external. Each reader owes the monitor one `beat`. |
| Report its own host failure | Documented limit: a local monitor requires an independent observer to detect power loss. |
| Build itself with the fleet it runs | The fleet runs a tagged release, never the working tree. One Project Manager and one builder work on `rolekit` at a time. |

## 15. Approved Decisions (1–12)

The owner approved all twelve architecture decisions. Reopening any row requires an explicit owner decision.

| # | Question | Decision | Reason |
|---|---|---|---|
| 1 | Core language and store | Rust binary (`rolekit`) with compiled-in SQLite, seeded as a fresh import without private git history. | Static binary runs cleanly inside per-tool hooks with no Python venv to rot and reuses existing lock and isolation fixtures. |
| 2 | Home repository | Grow `claude-agent-roles` (public, MIT). | Keeps one public surface with the existing leak gate. "Claude only" becomes one preset. |
| 3 | Store file layout | One SQLite file per machine with a `scope` column on every row. | Top role reads across scopes while payloads stay in files so SQLite rows hold no client text. |
| 4 | Verbs a session may call | Address-free verbs only. | Naming a receiver is a model routing decision. Operator scripts retain `send --to-role` under an operator identity. |
| 5 | Report to a role with no live holder | Hold in that role's queue and emit one payload-free alarm. | Forwarding silently changes payload access and ownership at the moment ownership is uncertain. |
| 6 | Rotation authority and handoff | `tick` and operator only. Cold start is the only path. A healthy old holder MAY attach one bounded note without delaying rotation. | One cold-start path that works when the holder is dead removes separate rescue rotations. |
| 7 | Default topology | Topology-neutral kit. Small default preset (`presets/solo.json`: owner-facing role, Worker, Researcher). Six roles as a second preset. | Avoids forcing standing roles until the cold-start drill proves them. |
| 8 | Triage grouping and summaries | Code selects, groups, closes, and routes. Optional small-model text per group with raw view fallback. | Moves every triage decision to code while preserving optional summary text and failing safe to raw view. |
| 9 | Enforcement level in v0 | Hooks deny, `tick` detects, and each adapter declares per-verb `enforced`, `detected`, or `open`. | Separate OS users per subscription CLI carry high upfront cost, so honesty about open doors replaces false guarantees. |
| 10 | Owner queue behavior | Throttle new spawns at owner limit or inflow ceiling. Never hide or drop an item. | Refusing or hiding a valid gate breaks the rule against failing by absence. |
| 11 | Work before kit code | Land pending fixes in existing tools (Phase 0) and adopt `SPEC.md` field names first. | Closes active silent-failure and lost-id gaps immediately during the core binary build. |
| 12 | First build phase | Monitor (`C3`) shipped together with `SPEC.md`, `plans/phase-*.md`, fresh `crates/rolekit`, fake runner, and isolation guard. | Closes the highest-ranked silent-failure gap with zero dependencies while putting the sandbox guard in place before the first test. |
