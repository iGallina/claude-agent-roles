# rolekit Specification

Summary: `rolekit` is one Rust CLI over one local SQLite store that coordinates AI agent sessions by code. This document holds every shared name, every numbered requirement, the door table and the Owner Desk. The six plan files in `plans/` name one test for each requirement.

**Code decides routing, doors, spawns, leases, lifecycle, liveness and what reaches the owner. A model writes task content and calls verbs that carry no receiver.** Two tools share this specification and this store. The kit is Sections 3 to 11 and 13. The Owner Desk is Section 12, and it is built last.

## Field names

This table is the single source for every name that code shares. A builder MUST copy these names exactly. This table wins over any other text in this repository.

| Group | Name | Values and rule |
|---|---|---|
| Home | `ROLEKIT_HOME` | Environment variable that holds the store and payload files. When it is unset, every command exits non-zero. |
| Caller | `ROLEKIT_SESSION` | Environment variable that the adapter sets to the session id at `spawn`. Code resolves the caller lease from it. A call without it is an operator call only with operator proof (GEN-6). |
| Exit codes | `0`, `2`, `1` | `0` = accepted. `2` = refused by a requirement (the refusal prints the requirement ID and the valid command). `1` = any other error. |
| Time | `*_at`, `*_until` | UTC, RFC 3339 text (`2026-01-31T12:00:00Z`), stamped by the CLI clock. `tick --now <time>` injects the clock. |
| Role key | `role_key` | Column and field name for a role key (grammar: Section 3). Examples: `cos`, `am+client-a`, `pm+checkout`, `worker+fix-race`. |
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
| Effector ids, `two-way` | `read`, `spawn-researcher`, `spawn-worker`, `worktree-write`, `push-unprotected`, `draft-pr`, `sandbox-test`, `internal-choice`, `job-pause`, `archive-ephemeral`, `docs-write`, `report` | Rows of the door table (Section 7.2). Each is `two-way` only inside its sandbox. |
| Effector ids, `one-way` | `outward-send`, `protected-merge`, `deploy`, `destructive-delete`, `spend`, `credentials`, `client-write`, `scope-cross`, `strategy-change`, `owner-fact`, `unknown` | `unknown` is the result for any effector that the table does not list. |
| Door counter | `false_one_way` | Count of `unknown` results that the operator later marked reversible. |
| Monitor state | `ok`, `late`, `failing`, `needs-hands` | Column `monitors.state`. |
| Beat kind | `ok`, `fail`, `needs-hands` | Column `monitors.last_beat_kind`. Flags: `--ok --count <N> --proof <p>` (add `--canary` for a canary read), `--fail --reason <r>`, `--needs-hands --runbook <step>`. |
| Monitor columns | `name`, `scope`, `interval_secs`, `late_after`, `state`, `last_ok_at`, `last_beat_at`, `last_beat_kind`, `last_count`, `last_proof`, `episode_id`, `repeat_count`, `runbook_step`, `canary_required`, `updated_at` | Table `monitors`. |
| Event kind | `beat_ok`, `beat_fail`, `needs_hands`, `alarm_raised`, `alarm_suppressed`, `recovered`, `refused` | Column `events.kind`. Later phases add kinds. They never rename these. |
| Monitor output | `ALARM <name> <state>`, `RECOVERED <name> <proof>` | One line of `tick` or `beat` stdout for each episode start and each episode end. |
| Session labels | `role`, `spawned_by_role`, `scope` | The adapter attaches all three at `spawn`. |
| Capability level | `enforced`, `detected`, `open` | One level for each verb: `spawn`, `send`, `report`, `rotate`, `archive`, `gate`. `enforced` = a harness hook denies a call that does not pass through `rolekit`. `detected` = `tick` finds the effect in one tick and raises one alarm. `open` = neither. The `paseo` adapter declares `rotate` (failed turn) and `archive` (archive outside `rolekit`) as `detected`: it diffs `paseo ls -g --json` in each tick. Its other verbs are `open`. |
| Tables | `leases`, `messages`, `monitors`, `pools`, `events`, `desk_items` | One SQLite file under `ROLEKIT_HOME`. Each row of each table has a non-empty `scope`. |
| Desk item | `key`, `scope`, `project`, `kind`, `state`, `title`, `description`, `options`, `door`, `priority`, `due_at`, `latest_safe_answer_at`, `assignee`, `reporter`, `labels`, `notes`, `est_minutes`, `links`, `dedupe_key`, `origin_order_id`, `filter_evidence`, `created_at`, `updated_at` | One row of `desk_items` (Phase 5, Section 12.6). `kind` is `decision` or `hands`. `filter_evidence` is `hands` or `owner-only`. |
| Desk item `state` | `admitted`, `advisor_review`, `owner_queue`, `decided`, `awaiting_receipt`, `closed`, `withdrawn`, `superseded`, `expired` | Closed set. |
| Desk counters | `reached_owner_7d`, `closed_by_owner_7d`, `defects`, `misses`, `hops_per_ask`, `two_way_reached_owner` | Printed by `rolekit status`. |

## 1. Conventions

The key words `MUST`, `MUST NOT`, `SHOULD`, `SHOULD NOT` and `MAY` follow RFC 2119 and RFC 8174.

**Requirements.** Each requirement has one ID, one tag and one phase. The tag `CODE` means that code decides and a test proves it. The tag `MODEL` means that a model chooses inside a closed set that code checks. Each ID has one named test in the plan file of its phase (`plans/phase-<Ph>-*.md`, section "Requirement tests"). A requirement without a named test is a defect of this document.

**Terms.** Each concept has one term. This document uses no synonym for a term in this table.

| Term | Meaning |
|---|---|
| Owner | The human that the roles work for. |
| Operator | The owner, or a script that runs with no `ROLEKIT_SESSION`. |
| Role | A durable responsibility that the roster defines. A role is a state file plus a queue. |
| Role key | The address of a role. Grammar in Section 3. |
| Session | One live run of a model in a harness. A session is a temporary visit to a role. |
| Lease | The store row that binds one role key to one session. |
| Holder | The session that has the `active` lease of a role. |
| Generation | The integer on a lease that grows by 1 on each bind. |
| Envelope | One row of `messages` with the fields in the Field names table. |
| Origin | The immutable record `origin{who, at, verbatim, source}` of a text that a principal wrote. |
| Effector | A tool that changes something outside the sandbox of the session. The door table lists each effector. |
| Door | The class that code computes for an effector: `two-way` or `one-way`. The term has no other meaning in this document. |
| Sandbox | A place where an undo exists by construction: a worktree or non-protected branch, a draft, staging, a soft delete, a paused schedule. |
| Desk item | One decision or one hands step that the Owner Desk holds for the owner. |
| Waiter | A role that an open `ask` or an open desk item blocks. |
| Episode | One continuous failure of one monitor, from its first alarm to its recovery. |
| Scope | The label that separates the data of one client or area from the data of another. |
| Adapter | The module that connects `rolekit` to one harness through the six runner calls. |

## 2. Rules R1 to R8

These eight rules are the summary. The requirement groups carry the normative text.

| # | Rule | Requirement groups |
|---|---|---|
| R1 | Every address is a role key. A session verb carries no receiver. | `KEY`, `VRB` |
| R2 | Code computes the door from the effector. `two-way` proceeds now. `one-way` waits. | `DOOR` |
| R3 | A `two-way` effect is reversible by construction, inside a sandbox. | `DOOR-3` |
| R4 | The origin travels verbatim to every child and to the session that executes. | `ORG` |
| R5 | Silence is a failure. One alarm for each episode. | `MON` |
| R6 | Only `tick` and the operator rotate or archive. | `LSE`, `LIF` |
| R7 | Each verb has one admission path with fixed checks. | `SPN`, `GRD` |
| R8 | A rule exists once as data with a test. A new mechanism names the mechanism that it retires. | `DOOR-9`, `REL-5`, each plan file |

General requirements:

| ID | Tag | Ph | Requirement |
|---|---|---|---|
| GEN-1 | CODE | 1 | When `ROLEKIT_HOME` is unset, every command except `help`, `version` and `build` MUST exit non-zero and MUST write no file. `build` MUST have `--out` or a `roles/` directory, and MUST NOT replace a file that has no generated-file note. |
| GEN-2 | CODE | 1 | A test or a drill MUST run only on a `ROLEKIT_HOME` that `rolekit init --sandbox` made, and only with an offline adapter: `fake`, the `cli` adapter in the sandbox, or a `paseo` replay. A live daemon or a network adapter MUST be refused. |
| GEN-3 | CODE | 1 | A command MUST exit `0` when accepted, `2` when a rule refuses it, and `1` on any other error. A refusal MUST print the requirement ID and the valid command. |
| GEN-4 | CODE | 1 | The binary MUST embed its git SHA. `rolekit version` MUST print it. |
| GEN-5 | CODE | 1 | The CLI clock MUST stamp every time field. `tick --now <time>` MUST replace the clock for that call. |
| GEN-6 | CODE | 2 | Code MUST resolve the caller lease from `ROLEKIT_SESSION`. A call without `ROLEKIT_SESSION` is an operator call only when `ROLEKIT_HOME` is a sandbox home or the operator token file is valid: a regular file of mode 0600, outside `ROLEKIT_HOME` (the path is resolved through links, also when its directory does not exist yet), whose token has the SHA-256 that `rolekit operator init` stored in the store of this `ROLEKIT_HOME`. `rolekit operator init` needs `ROLEKIT_HOME` (GEN-1 applies) and an existing store. Every call with no `ROLEKIT_SESSION` needs this proof in a live home, except `init` on a home with no store, `doctor`, `beat`, `check`, `drill`, `presets` (also `preset`) and `tick` without `--now`. Most operator verbs still refuse a blank `ROLEKIT_SESSION`; `outward approve|send|probe|reconcile`, `approval record`, `door mark-reversible` and `operator init` treat a blank value as no session (the caller then needs the token as the operator). `rolekit operator init` MUST exit `2` when the store already holds an operator token, and MUST NOT change the stored hash. `init` never runs under a session and never turns a live home into a sandbox. Any other call without `ROLEKIT_SESSION` MUST exit `2` on an operator verb and name `rolekit operator init`. |
| GEN-7 | CODE | 2 | The same policy, store state, caller, command and observations MUST give the same decision. Payload text MUST NOT change a receiver, a door or a transition. One exception, in the digest only (its state is not a ledger transition): a pull request link found in payload text names the merge that closes a digest item, and an observed open state must come before the merge. |

## 3. Role key

```abnf
role-key  = role-type *( "+" segment )
role-type = label
segment   = label
label     = alnum *( alnum / "-" )
alnum     = %x61-7A / %x30-39 ; lowercase ASCII a-z, digits 0-9
```

| ID | Tag | Ph | Requirement |
|---|---|---|---|
| KEY-1 | CODE | 1 | A `label` MUST start and end with `alnum`, MUST NOT contain `--`, and MUST be 1 to 32 bytes long. |
| KEY-2 | CODE | 1 | A role key MUST be at most 128 bytes long. |
| KEY-3 | CODE | 1 | The parser MUST refuse a UUID-shaped string, an uppercase letter, whitespace, a colon, a slash and an underscore. |
| KEY-4 | CODE | 2 | `role-type` MUST be a role type that the loaded roster declares. |
| KEY-5 | CODE | 2 | Each address in a command, a store row, a session label and a brief MUST be a role key. |

## 4. Store and scope

| Table | Phase | Purpose |
|---|---|---|
| `monitors` | 1 | One row for each monitored source: deadline, state, episode, repeat counter. |
| `events` | 1 | Append-only audit log. |
| roster file | 2 | A file, not a table: role types, `may_spawn` edges, thresholds and caps, loaded from a git-tracked file or a preset. |
| `leases` | 2 | One row for each role key: holder, generation, state. |
| `messages` | 2 | Envelopes: deliveries, receipts, outcomes, origin and decided records, outward sends. |
| `pools` | 4 | Provider and account capacity: allowed scopes, `closed_until`, work-in-progress limit. |
| `desk_items` | 5 | Desk items, dedupe keys, filter evidence, advisor records. |

| ID | Tag | Ph | Requirement |
|---|---|---|---|
| STO-1 | CODE | 1 | `rolekit` MUST keep one SQLite file in WAL mode under `ROLEKIT_HOME`. |
| STO-2 | CODE | 1 | Each row of each table MUST have a non-empty `scope`. |
| STO-3 | CODE | 1 | Code MUST write one `events` row for each state transition, each refusal and each policy change. No command MAY change or delete an `events` row. |
| STO-4 | CODE | 2 | Message content MUST stay in the file at `payload_path`. A store row MUST NOT hold payload text. |
| STO-5 | CODE | 2 | A session id MUST exist only in `leases.holder_session_id`. Code MUST read it only when it calls the adapter. |

## 5. Verbs

A session calls verbs that carry no receiver. Code computes `to_role`.

| Verb | Caller | `to_role` that code computes |
|---|---|---|
| `rolekit report --status <STATE> [--payload <PATH>]` | Session | `reply_to_role` of the caller lease. |
| `rolekit ask --options <JSON_PATH> [--due <DURATION>]` | Session | None for `two-way`. `reply_to_role` for `one-way` (Section 7). |
| `rolekit answer --id <ID> --payload <PATH>` | Session | `from_role` of row `<ID>`. |
| `rolekit escalate --payload <PATH>` | Session | The parent of `reply_to_role` in the roster. |
| `rolekit delegate --role <ROLE_KEY> --payload <PATH>` | Session | `<ROLE_KEY>`, after spawn admission (Section 11). |
| `rolekit pending` | Session | Lists rows for the caller role key that are not `acked`. |
| `rolekit ack --id <ID>` | Session | Records the receipt of row `<ID>`. |
| `rolekit send --to-role <ROLE_KEY> --payload <PATH>` | Operator | `<ROLE_KEY>`. |

| ID | Tag | Ph | Requirement |
|---|---|---|---|
| VRB-1 | CODE | 2 | Code MUST compute `to_role` as the table above shows. A session verb MUST accept no receiver argument, except the child role key of `delegate`. |
| VRB-2 | CODE | 2 | Code MUST stamp `id`, `from_role`, `generation`, `scope` and `created_at`. Code MUST NOT read them from an argument. |
| VRB-3 | CODE | 2 | A session id as a target MUST exit `2` and MUST store no row. |
| VRB-4 | CODE | 2 | `send --to-role` with `ROLEKIT_SESSION` set MUST exit `2`. |
| VRB-5 | CODE | 2 | A second enqueue with the same `idempotency_key` MUST return the first row and MUST cause no second delivery. |
| VRB-6 | CODE | 2 | `rolekit status` MUST print `hops_per_ask` and `two_way_reached_owner`. |

## 6. Origin

| ID | Tag | Ph | Requirement |
|---|---|---|---|
| ORG-1 | CODE | 2 | Code MUST refuse each change to an origin after its creation. No session verb MAY accept an origin field as an argument. |
| ORG-2 | CODE | 2 | On `delegate` and on spawn, code MUST copy the origin of the parent row into the child brief and into each envelope that descends from it. |
| ORG-3 | CODE | 2 | Code MUST store an owner approval of a `one-way` ask as an origin bound to the hash of the exact payload and to the source revision. |
| ORG-4 | CODE | 2 | Code MUST deliver the approval origin to the row of the session that executes, in at most 2 hops from the owner. |
| ORG-5 | CODE | 2 | `rolekit approval check --key <ASK-id>` MUST exit `0` only when an approval origin with the same payload hash exists. The session that executes calls it and needs no second approval. |
| ORG-6 | MODEL | 2 | A model MAY write a summary or a plan beside the origin. Code MUST keep that text in the payload, apart from `origin.verbatim`. |

## 7. Door classifier

No program decides whether an arbitrary action is reversible. Code therefore decides three narrower things. It decides which effector an option calls and whether the sandbox of that effector exists. It decides whether a judgment topic is in a closed registry.

### 7.1 Requirements

| ID | Tag | Ph | Requirement |
|---|---|---|---|
| DOOR-1 | CODE | 2 | Each `ask` option MUST be `{label, effect, undo}`, with one `recommended` index. An `effect` that is not an effector id MUST get the id `unknown`. |
| DOOR-2 | CODE | 2 | Code MUST compute `door` from the effector of the recommended option and the door table. |
| DOOR-3 | CODE | 2 | A `two-way` row MUST apply only when its sandbox exists. When the sandbox is absent, code MUST return `one-way`. |
| DOOR-4 | CODE | 2 | On `two-way`, `ask` MUST print `PROCEED` in the same call, write `decided{rule, undo, override_until}`, and add one line to the list "Decided without you". |
| DOOR-5 | CODE | 2 | On `one-way`, `ask` MUST print `WAIT <key>` and route the row to `reply_to_role`. Code MUST NOT apply a `one-way` option without an approval origin, also after `due_at`. |
| DOOR-6 | CODE | 2 | The effector `unknown` MUST give `one-way`. Code MUST increment `false_one_way` when the operator marks that result reversible. |
| DOOR-7 | MODEL | 2 | A model MAY raise a door to `one-way` with `ask --raise`. Code MUST refuse (`2`) each input that lowers a door. |
| DOOR-8 | CODE | 2 | When a `WAIT` row has no state change for `T` (default 15 minutes), `tick` MUST route it to the parent of `to_role` and print one alarm. |
| DOOR-9 | CODE | 2 | The door table MUST be one JSON file that every guard loads, with one test for each row. |
| DOOR-10 | MODEL | 2 | For a question with no effector, a model MAY select one topic from the closed owner-topic registry. A topic outside the registry MUST exit `2`. With no topic, the row waits for `reply_to_role` and MUST NOT become a desk item. |
| DOOR-11 | CODE | 2 | `rolekit decided` MUST list each `decided` row with its `undo` until `override_until`. |
| DOOR-12 | MODEL | 2 | After `WAIT`, the asker SHOULD record a state from which it can continue, and SHOULD take other work. The `WAIT` output MUST print this instruction on its second line. |

### 7.2 Door table

| Effector id | Door | Effect | Sandbox or condition |
|---|---|---|---|
| `read` | `two-way` | Read-only query or file inspection | Inside the caller scope |
| `spawn-researcher` | `two-way` | Spawn a Researcher | Read-only preset, open pool in scope, valid `may_spawn` |
| `spawn-worker` | `two-way` | Spawn a Task Worker inside an approved task | Own worktree, valid `may_spawn`, below the work-in-progress limit |
| `worktree-write` | `two-way` | Edit, commit or create a branch | Own worktree, non-protected branch |
| `push-unprotected` | `two-way` | Push a non-protected branch | Non-protected branch |
| `draft-pr` | `two-way` | Open a draft pull request | Draft state |
| `sandbox-test` | `two-way` | Run tests | Sandbox `ROLEKIT_HOME` and `fake` adapter |
| `internal-choice` | `two-way` | Select one of the internal designs inside the approved task | Inside the task scope and the model map |
| `job-pause` | `two-way` | Pause, retry or resume an own scheduled job | No deletion |
| `archive-ephemeral` | `two-way` | Archive a finished session that holds no standing role | Report accepted (`LIF-8`) |
| `docs-write` | `two-way` | Change docs, plans or state files in the own repository | Own worktree, non-protected branch |
| `report` | `two-way` | `report` to `reply_to_role` | Active lease |
| `outward-send` | `one-way` | Send to a person or to a system that other persons read | Owner approves the exact text |
| `protected-merge` | `one-way` | Merge or push to a protected branch | Owner or a gate rule approves |
| `deploy` | `one-way` | Deploy, production data write, schema migration | Always waits |
| `destructive-delete` | `one-way` | Delete with no backup: `rm` outside the worktree, force push, `branch -D`, drop | Always waits |
| `spend` | `one-way` | Spend, more paid usage, new subscription | Always waits |
| `credentials` | `one-way` | Credentials, keychain, hooks, allow-lists, system daemons, `sudo` | Always waits |
| `client-write` | `one-way` | Write to a client host or a client system | Always waits |
| `scope-cross` | `one-way` | Cross a scope or a pool boundary | Refused at admission |
| `strategy-change` | `one-way` | Priorities, start or stop of a project, pricing, roster, authority table | Always waits |
| `owner-fact` | `one-way` | A fact that only the owner has, or a taste judgment | Always waits, with proof that a lookup ran |
| `unknown` | `one-way` | Each effector that this table does not list | Counted (`DOOR-6`) |

## 8. Lease

| From | Trigger | To | Behavior |
|---|---|---|---|
| `vacant` | `bind` | `active` | `generation` + 1. Store `holder_session_id`, `spawned_by_role`, `reply_to_role`, `scope`. |
| `active` | `tick` or operator `rotate` | `rotating`, then `active` | Cold start under the write lock. The old lease becomes `retired`. The new lease has `generation` + 1. |
| `active` | `tick` or operator `archive` | `retired` | List the active child leases. Call adapter `archive`. |
| `active` | `tick` finds no session for the holder | `vacant` | One alarm in that `tick`. |

| ID | Tag | Ph | Requirement |
|---|---|---|---|
| LSE-1 | CODE | 2 | At most one `active` lease MUST exist for each role key. |
| LSE-2 | CODE | 2 | Each bind MUST increment `generation` by 1 under the store write lock. |
| LSE-3 | CODE | 2 | A call that changes state with a stale generation, or from a `retired` lease, MUST exit `2`. |
| LSE-4 | CODE | 2 | Rows for a role MUST go to the holder at delivery time. Code MUST send nothing to a `retired` session. |
| LIF-1 | CODE | 3 | `rotate` and `archive` with `ROLEKIT_SESSION` set MUST exit `2`. Only `tick` and the operator rotate or archive. |
| LIF-2 | CODE | 3 | Rotation MUST start the new holder from the ledger and the role state file, with zero calls to the old holder. |
| LIF-3 | CODE | 3 | A healthy old holder MAY attach one bounded note. Rotation MUST NOT wait for it. |
| LIF-4 | CODE | 3 | Concurrent rotations of one role key MUST leave exactly one `active` lease. |
| LIF-5 | CODE | 3 | The closer MUST NOT archive a session that holds an `active` lease, except through a rotation or an `archive` transition. |
| LIF-6 | CODE | 3 | `archive` MUST print each active child lease before it archives a parent. |
| LIF-7 | CODE | 3 | When a holder session is absent or was archived outside `rolekit`, the next `tick` MUST set the lease `vacant` and print one alarm. |
| LIF-8 | CODE | 3 | `tick` MUST rotate a holder that passes its context budget or cannot take a turn. `tick` MUST archive an ephemeral role only after the `done_when` command of its roster entry (`role.done_when`) exits `0`. The command comes from the roster only: a command a session writes in a brief never runs with operator rights. |

## 9. Messages

Delivery, receipt and outcome are three separate records.

| Record | Internal message | Outward send |
|---|---|---|
| Delivery | Adapter `send` succeeded for the holder. | The channel accepted the request. |
| Receipt | The holder called `ack` with the current generation. | A probe read back the permalink or the message id. |
| Outcome | Work accepted, question answered, or escalation closed. | Item closed with the receipt link. |

| From | Trigger | To | Behavior |
|---|---|---|---|
| (new) | Enqueue | `queued` | Atomic insert. |
| `queued` | `deliver`, `active` lease | `delivered` | Read `holder_session_id`, call adapter `send`, record the delivery. |
| `queued` | `deliver`, no holder | `queued` | Hold the row. One alarm with no payload. |
| `delivered` | `ack`, current generation | `acked` | Record the receipt. |
| `acked` | `answer`, or accepted report | `closed` | Record the outcome. |
| `pending_approval` | Owner approves the exact text | `approved` | Bind the approval origin (`ORG-3`). |
| `approved` | Channel wrapper sends | `sending` | Record the attempt before the network call. |
| `sending` | Probe reads back the receipt | `sent` | Record the receipt. |
| `sending` | Timeout, error, or no receipt | `uncertain` | One alarm. |

| ID | Tag | Ph | Requirement |
|---|---|---|---|
| MSG-1 | CODE | 2 | Code MUST record delivery, receipt and outcome as three records. |
| MSG-2 | CODE | 2 | A crash after enqueue and two restarts MUST give exactly one delivery. |
| MSG-3 | CODE | 2 | `deliver` to a role with no holder MUST keep the row `queued`, print one alarm with no payload, and forward to no other role. |
| MSG-4 | CODE | 2 | An `ask` that is not `acked` after `due_at` MUST raise one alarm for each episode. |
| MSG-5 | CODE | 2 | When a child session ends with no `report`, code MUST insert one `stopped-no-report` row to its `reply_to_role`. |
| MSG-6 | CODE | 2 | Code MUST refuse (`2`) a delivery when the `scope` of the row and the `scope` of the target lease differ. |
| OUT-1 | CODE | 5 | An approval MUST bind to the payload hash and the source-thread revision. A new revision MUST return the row to `pending_approval`. |
| OUT-2 | CODE | 5 | Code MUST set `sent` only after the probe reads back the permalink or the message id. |
| OUT-3 | CODE | 5 | Code MUST NOT replay an `uncertain` row. Only the operator reconciles it. |

## 10. Monitor

Each reader, wrapper and scheduled job reports with `rolekit beat`. `rolekit tick` compares each deadline with the clock. The deadline of a monitor is `last_ok_at` + `interval_secs` × `late_after`.

| From | Event | To | Output |
|---|---|---|---|
| `ok` | `--ok` beat | `ok` | Update `last_ok_at`, `last_count`, `last_proof`. No alarm. |
| `ok` | `tick` after the deadline | `late` | Open an episode. One `ALARM` line. |
| `ok`, `late` | `--fail` beat | `failing` | Open an episode if none is open. One `ALARM` line for each episode. |
| `late`, `failing` | Later `tick` or `--fail` beat | same | `repeat_count` + 1. No alarm. No model wake. |
| any | `--needs-hands` beat | `needs-hands` | Store `runbook_step`. Stop retries and model wakes. |
| `late`, `failing`, `needs-hands` | `--ok` beat | `ok` | Close the episode. One `RECOVERED` line. |

| ID | Tag | Ph | Requirement |
|---|---|---|---|
| MON-1 | CODE | 1 | `beat --ok --count 0` MUST be a healthy record and MUST keep state `ok`. |
| MON-2 | CODE | 1 | An empty read and a failed read MUST be different records (`last_beat_kind` `ok` and `fail`). |
| MON-3 | CODE | 1 | The first `tick` after the deadline MUST set `late` and print exactly one `ALARM` line. |
| MON-4 | CODE | 1 | Each later `tick` or `--fail` beat in the same episode MUST print no alarm, MUST wake no model, and MUST increment `repeat_count`. |
| MON-5 | CODE | 1 | The first `--fail` beat MUST set `failing` and print exactly one `ALARM` line. |
| MON-6 | CODE | 1 | An `--ok` beat in an episode MUST close it and print exactly one `RECOVERED <name> <proof>` line. |
| MON-7 | CODE | 1 | `beat --needs-hands --runbook <step>` MUST set `needs-hands`, store the step, and stop retries and model wakes for that monitor. |
| MON-8 | CODE | 1 | After `rolekit monitor require-canary <name>`, only `beat --ok --canary` MUST clear `canary_required`. Until then an `--ok` beat MUST NOT close an episode. |
| MON-9 | CODE | 1 | An alarm that is not critical SHOULD wait until the quiet hours of the owner end. |
| MON-10 | CODE | 1 | Each reader and each scheduled job MUST call `beat` once for each run. |

## 11. Spawn admission, guards and permission presets

A ledger rule does not reach the permission prompt of a harness. The permission preset closes that gap.

| ID | Tag | Ph | Requirement |
|---|---|---|---|
| SPN-1 | CODE | 4 | `rolekit spawn --role <key>` MUST exit `2` when the caller has no `may_spawn` edge to the role type. The edges also set the depth limit. |
| SPN-2 | CODE | 4 | Spawn MUST exit `2` when the pool does not allow the `scope` of the role. |
| SPN-3 | CODE | 4 | Spawn MUST exit `2` when the role spec has an option that the provider-model map does not list for its provider. |
| SPN-4 | CODE | 4 | Spawn on a closed pool MUST exit `2` and print `closed until <T>`. Code MUST NOT move the work to a provider that the roster does not allow. |
| SPN-5 | CODE | 4 | Spawn of an unattended role with no permission preset MUST exit `2`. |
| SPN-6 | CODE | 4 | Spawn above the work-in-progress limit of the pool MUST exit `2`. |
| SPN-7 | CODE | 4 | An accepted spawn MUST record `spawned_by_role`, copy the origin (`ORG-2`), write the fixed report line into the brief, and attach the labels `role`, `spawned_by_role`, `scope`. |
| SPN-8 | MODEL | 4 | A model selects the role of a child and writes the brief text. Code MUST accept only a role from the `may_spawn` set of the caller. |
| PRE-1 | CODE | 4 | Code MUST generate one permission preset for each role from the door table. With it, a `two-way` command inside the sandbox of the role MUST raise no prompt. |
| PRE-2 | CODE | 4 | A permission prompt that stays open longer than `N` minutes (default 10) MUST become one `report` row with state `BLOCKED` to `reply_to_role`, with the exact call. |
| GRD-1 | CODE | 4 | `rolekit check <verb> <args>` MUST be a pure function that prints allow, or deny with the valid `rolekit` command. |
| GRD-2 | CODE | 4 | When a command matches a `one-way` effector, the guard MUST deny it and open one `WAIT` row. |
| GRD-3 | CODE | 4 | Where the adapter declares `spawn` as `enforced`, a harness hook MUST deny a session-create call that does not pass through `rolekit spawn`. |
| GRD-4 | CODE | 4 | The push guard MUST run the leak scan and deny the push on a hit. |

## 12. Owner Desk

The Owner Desk (`rolekit desk`) is the only path from a role to the owner. It is a separate module with its own drills. It uses the ledger (Section 9) and the door classifier (Section 7). It is the last deliverable of Phase 5, and it runs in shadow first.

### 12.1 Admission, dedupe key, caps and inflow ceiling

`inflow_ceiling` = measured owner throughput ÷ owner share. The start value is 3 for each day ÷ 0.30 = 10 for each day.

| ID | Tag | Ph | Requirement |
|---|---|---|---|
| DSK-1 | CODE | 5 | Only the owner-facing role, a role with `desk_creator` in the roster, and a code guard MAY create a desk item. Each other caller MUST exit `2`. |
| DSK-2 | CODE | 5 | Each create MUST carry an `origin_order_id`, or a trigger that code recorded plus one live waiter. Work that nobody ordered makes no desk item. |
| DSK-3 | CODE | 5 | `dedupe_key` MUST be `scope` + `project` + controlled decision kind + stable subject + decision epoch, under a unique constraint. Concurrent creates MUST attach to one desk item and keep each waiter. |
| DSK-4 | CODE | 5 | Code MUST NOT merge desk items because their titles are similar. |
| DSK-5 | CODE | 5 | A create with a closed `dedupe_key` MUST fail for 7 days and print the recorded outcome, unless the source revision changed. |
| DSK-6 | CODE | 5 | Caps MUST apply for each role, each project and each burst window. The cap values are roster data. Each refusal MUST write one `events` row. |
| DSK-7 | CODE | 5 | Above a cap, code MUST queue the desk item and refuse (`2`) a spawn that adds work, with the reason and the next check time. Code MUST NOT hide or drop a valid desk item. |
| DSK-8 | MODEL | 5 | A model selects the project of a free-text order from the closed project set. An unknown project MUST exit `2`. |
| DSK-9 | CODE | 5 | Code MUST compute `inflow_ceiling` from the two roster numbers. `rolekit status` MUST print `reached_owner_7d` and `closed_by_owner_7d`. |
| DSK-10 | CODE | 5 | While inflow is above `inflow_ceiling`, the spawn refusal of `DSK-7` MUST apply. |

### 12.2 Filter and counters

| ID | Tag | Ph | Requirement |
|---|---|---|---|
| DSK-11 | CODE | 5 | A desk item MUST reach the owner only with `filter_evidence` `hands` or `owner-only`, each with a registry record. |
| DSK-12 | CODE | 5 | `hands` MUST name a step from the hands registry: device pairing, keychain, hardware token, firewall prompt, payment confirmation. |
| DSK-13 | CODE | 5 | `owner-only` MUST name a `one-way` row of the door table or a topic of the owner-topic registry (`DOOR-10`). `owner-fact` MUST also have a record that the lookup ran. |
| DSK-14 | CODE | 5 | Code MUST count `defects` (reached the owner and failed the filter) and `misses` (closed without the owner, then the owner overrode). `rolekit status` MUST print both. |

### 12.3 Advisor promotion

An advisor MAY answer for the owner in one slice. A slice is one project × one decision class.

| ID | Tag | Ph | Requirement |
|---|---|---|---|
| DSK-15 | CODE | 5 | A slice MUST stay in `shadow` until 20 desk items show at least 95 % agreement with the owner. |
| DSK-16 | CODE | 5 | Code MUST return a slice to `shadow` on more than 5 % overrides in its last 20 desk items, or on 2 consecutive overrides. |
| DSK-17 | CODE | 5 | A rule that sends more desk items to the owner MUST apply at once. A rule that sends fewer MUST wait for an owner approval. An approval is bound to one slice (one `project` and one class): it MUST NOT apply to another slice, and code MUST use it once. |
| DSK-18 | CODE | 5 | Code MUST NOT use a confidence that a model reports as a condition for promotion or for execution. |
| DSK-19 | CODE | 5 | The `undo` of an advisor action MUST come from its registered action template. The advisor MUST NOT write an `undo`. |

### 12.4 Typed executor

| ID | Tag | Ph | Requirement |
|---|---|---|---|
| DSK-20 | CODE | 5 | Only a registered action template MAY execute. Each execution MUST carry an `idempotency_key`. |
| DSK-21 | CODE | 5 | At commit, code MUST check the source revision and the policy version. A stale value MUST exit `2`. |
| DSK-22 | CODE | 5 | Code MUST reserve the worst-case cost and the `undo` in the same transaction as the execution. |
| DSK-23 | CODE | 5 | On an owner override, code MUST run the inverse and check its result. Only then MAY code send the new answer to the waiters. |
| DSK-24 | CODE | 5 | An inverse that fails MUST freeze each dependent desk item and open exactly one recovery desk item. |
| DSK-25 | CODE | 5 | Code MUST disable advisor execution on an adapter that does not declare `gate` as `enforced`. |

### 12.5 Chat path, under-escalation audit and client boundary

The plan names the first control "the chat door". This document names it the chat path, because door has one meaning here.

| ID | Tag | Ph | Requirement |
|---|---|---|---|
| DSK-26 | CODE | 5 | At the end of each turn, code MUST check for a question to the owner that is outside the desk. Code MUST convert it into a desk item or refuse it. |
| DSK-27 | CODE | 5 | An answer that the owner gives inside a session MUST bind to the open desk item. It MUST reach each waiter exactly once, also after a rotation. |
| DSK-28 | CODE | 5 | Code MUST write one `events` row for each refused create, each cap hit and each `ask` that a parent role answered. |
| DSK-29 | CODE | 5 | `rolekit desk audit-sample` MUST select a random sample of those rows each week for the owner. |
| DSK-30 | CODE | 5 | Code MUST raise one alarm when the escalation rate of a role falls below the roster threshold. The default is 50 % of its rate in the last 28 days. |
| DSK-31 | CODE | 5 | Client text MUST stay in storage that its `scope` owns. A session MUST read it only through the scoped CLI. |
| DSK-32 | CODE | 5 | The aggregate store file MUST be readable only by the operator account. `rolekit doctor` MUST report a wider file mode as a release blocker. |
| DSK-33 | CODE | 5 | A reader of scope `client-b` MUST see zero text of scope `client-a` in each desk view and in `desk.md`. |

### 12.6 Fields, owner view and expiry

| Field | Filled by | Rule |
|---|---|---|
| `key` | CODE | The external key when one exists (for example `EXT-101`). Otherwise `DESK-<n>`. |
| `scope`, `project`, `dedupe_key`, `origin_order_id` | CODE | Section 12.1. |
| `kind`, `door`, `filter_evidence` | CODE | `kind` is `decision` or `hands`. `door` from Section 7. |
| `priority` | CODE | Position in the owner view (`DSK-35`). |
| `due_at`, `latest_safe_answer_at` | CODE | `latest_safe_answer_at` = `due_at` − execution lead time. |
| `assignee`, `reporter` | CODE | `assignee` is the owner or a role key. `reporter` is a role key. |
| `state`, `created_at`, `updated_at` | CODE | States in the Field names table. |
| `title`, `description`, `options` | MODEL | The description is specific and measurable. One option is marked as the default. Each option names an effector id. |
| `labels`, `notes`, `links` | MODEL | A label gives no priority and no authority. |
| `est_minutes` | MODEL | Estimated owner time for a `hands` desk item. |

| ID | Tag | Ph | Requirement |
|---|---|---|---|
| DSK-34 | MODEL | 5 | A desk item has three kinds of field. (1) Code computes `key`, `dedupe_key`, `door`, `priority`, `state`, `created_at`, `updated_at`, `latest_safe_answer_at`, `assignee`, `reporter`, `lead_secs`, `has_money` and `expires_at`: a create that supplies one MUST be refused. (2) The caller names `scope`, `project`, `decision_kind`, `subject`, `epoch`, `origin_order_id`, `external_key`, `external_due_at`, `trigger` and `waiter`: code MUST check each against the lease and the registry, and MUST NOT take the caller's word for what it proves. (3) A model drafts `title`, `description`, `options`, `labels`, `notes`, `links` and `est_minutes`. |
| DSK-35 | CODE | 5 | The owner view MUST sort by `latest_safe_answer_at`, reserve one slot for the oldest open desk item, and pack `hands` desk items into one time box. |
| DSK-36 | CODE | 5 | Delivery to the owner MUST batch two times each day and respect quiet hours. The times are roster data. |
| DSK-37 | CODE | 5 | Code MUST generate the decisions UI view and one `desk.md` from the same query. |
| DSK-38 | CODE | 5 | A mootness probe MUST close a desk item when its source is resolved, and MUST inform each waiter. |
| DSK-39 | CODE | 5 | A desk item with money or with an external due date MUST NOT expire. |
| DSK-40 | CODE | 5 | Each desk list MUST run in shadow beside the legacy list, with a cursor and a rollback. A legacy list retires only after its shadow counts match. |

## 13. Runner interface and adapters

| # | Call | Input | Output |
|---|---|---|---|
| 1 | `spawn` | Role spec, provider, model, option map, permission preset, labels, prompt path | Session id |
| 2 | `send` | Session id, message text | Delivery status |
| 3 | `list` | None | Live sessions with labels |
| 4 | `inspect` | Session id | Context size, turn health, age of an open prompt, labels |
| 5 | `archive` | Session id | Archive status |
| 6 | `observe` | Cursor | Events and the next cursor: turn failure, archive outside `rolekit`, permission prompt, unsupported model, exit with no report |

Three adapters ship: `fake` (tests and drills), `paseo` (a harness with a daemon) and `cli` (a harness with no daemon).

| ID | Tag | Ph | Requirement |
|---|---|---|---|
| RUN-1 | CODE | 1 | The `fake` adapter MUST implement the six calls in memory, with no account, no network and no model. |
| RUN-2 | CODE | 1 | Adapter `spawn` MUST attach the labels `role`, `spawned_by_role`, `scope`, and set `ROLEKIT_SESSION`. |
| ADP-1 | CODE | 5 | Each adapter MUST declare one capability level for each verb: `spawn`, `send`, `report`, `rotate`, `archive`, `gate`. Each adapter MUST list the runner versions it was tested against, each with a recorded fixture set, and MUST refuse any other version with an `ADP-1` error that names the nearest tested version. |
| ADP-2 | CODE | 5 | The conformance suite MUST pass on `fake` and on `cli`. |
| ADP-3 | CODE | 5 | The `paseo` adapter MUST pass a replay of recorded observations with no daemon, and MUST send nothing to a `retired` session. |
| ADP-4 | CODE | 5 | `rolekit doctor` MUST print the capability level of each verb and the installed SHA against the repository head. It MUST print each literal session id outside `leases`, each lease with no session and each session with no lease. It MUST print the count and the oldest age of open desk items. |
| ADP-5 | CODE | 5 | CLI output and docs MUST claim only that code controls what passes through `rolekit`. They MUST NOT claim full enforcement while a verb is `detected` or `open`. |
| TRI-1 | CODE | 5 | Triage MUST select, group by task, role and kind, suppress closed items, and route. The route is the `events` row for each group. The raw view MUST always be available. |
| TRI-2 | MODEL | 5 | A small model MAY write one summary for each group. On bad output, code MUST show the raw view and raise no alarm. |

## 14. Release

| ID | Tag | Ph | Requirement |
|---|---|---|---|
| REL-1 | CODE | 6 | Each drill MUST pass on a clean machine from `README.md` alone, with no account, no model and no network. |
| REL-2 | CODE | 6 | `presets/solo.json` MUST load as the default roster with no private file. `presets/six-roles.json` MUST load as the second preset. |
| REL-3 | CODE | 6 | CI MUST run `cargo test`, each drill, the Python tests and the leak scan on each push. |
| REL-4 | CODE | 6 | The live fleet MUST run a tagged release binary, not a working tree. |
| REL-5 | CODE | 6 | `rolekit build` SHOULD generate `PROTOCOL.md` and the role prompts from the roster. A rule that code enforces SHOULD leave the prose. |
| REL-6 | CODE | 6 | The docs MUST include a runbook, an adapter guide, the limits of Section 16 and an anonymized failure catalog. |

Done, for each phase, means merged, installed, and one drill passed on the installed binary.

## 15. Code and model boundary

Code owns each control decision. A model owns task content, and five bounded selections.

| Decision | Owner | Requirement |
|---|---|---|
| Receiver of a report, a question or an answer | CODE | `VRB-1` |
| Door of an `ask` | CODE. A model MAY only raise it. | `DOOR-2`, `DOOR-7` |
| Topic of a question with no effector | MODEL, from the closed owner-topic registry | `DOOR-10` |
| Provider, model, options and permission preset of a role | CODE | `SPN-3`, `PRE-1` |
| Role of a child, and the brief text | MODEL, from the `may_spawn` set | `SPN-8` |
| Text beside an origin | MODEL | `ORG-6` |
| Acceptance of a child report | CODE first (`done_when`). Deeper review stays with a reviewer role. | `LIF-8` |
| Time and executor of a rotation or an archive | CODE | `LIF-1`, `LIF-8` |
| Content of the cold start | CODE: store, state file, origin, git. One optional note. | `LIF-2`, `LIF-3` |
| Desk admission, dedupe, filter, caps, order | CODE | `DSK-1` to `DSK-14`, `DSK-35` |
| Project of a free-text order | MODEL, from the closed project set | `DSK-8` |
| Text of a desk item | MODEL | `DSK-34` |
| Summary of a triage group | MODEL, optional | `TRI-2` |
| A claim of `ok`, `sent`, a time or a count | CODE | `MON-1`, `OUT-2`, `GEN-5` |
| A `one-way` command | CODE | `GRD-2` |
| Raise, repeat or mute an alarm | CODE | `MON-3` to `MON-7` |
| "Merged, so done" | CODE | `ADP-4`, Section 14 |

## 16. Limits that `rolekit` shows and does not fix

| `rolekit` does not | What the operator sees |
|---|---|
| Decide strategy or owner-only facts | `rolekit status`: desk count, overdue count, oldest desk item, the counters of the Field names table. |
| Do a step that needs hands | The monitor state `needs-hands` with the runbook step. |
| Judge an outward draft | A draft bound to its source revision. It becomes stale when the thread moves. |
| Make capacity | `closed until <T>` on spawn. A provider that the roster does not allow stays not allowed. |
| Answer a `one-way` permission prompt | One `BLOCKED` row with the exact call (`PRE-2`). |
| Isolate data across the host OS or across machines | The capability matrix of `rolekit doctor`. `rolekit` checks `scope` at spawn, delivery, desk views and push. |
| Read external channels or draw the UI | Readers and the UI stay external. Each reader owes one `beat`. |
| Report the failure of its own host | A documented limit. A local monitor needs an independent observer. |
| Build itself with the fleet that it runs | The fleet runs a tagged release (`REL-4`). |

## 17. Phases, components and decisions

[plans/README.md](plans/README.md) is the single source for the phase table, the component map, the owner gates and the approved decisions. Where a plan file and this document differ on a name or a requirement, this document wins. Where they differ on what a phase ships, retires or proves, the phase table wins.
