# Review Finding IDs

Summary: one-line index of the internal review finding IDs (`F-nn`, `N-nn`, `G-nn`, `P-n`, `Dn`, `B-25b`) referenced in code comments and tests. Each ID traces a defect found during pre-release code reviews to its fix and regression test. Spec and door-crate checklist IDs (`A1`-`A15`, `N1`-`N10`) live in [plans/review-findings.md](../plans/review-findings.md). The door-crate findings of reviewer C in that file are a different series from the owner decisions below.

## Owner decisions (council rounds 3 and 4)

| ID | Summary |
|---|---|
| `D3` | `build` is exempt from `GEN-1` (`F-15`). |
| `D4` | `answer` is refused on a one-way ask (`DOOR-5`). |
| `D5` | `DSK-34` rank and expiry are code-computed fields, never the creator's (`F-89c`). |
| `D6` | No ephemeral role type in `desk.creators` (`A10`). |
| `D7` | `desk record-lookup` is operator-only (`F-89a`). |
| `D8` | The store keeps the SHA-256 of the operator token; `check_token` compares it (`F-01`). |
| `D9` | `done_when` comes from the roster only (`G-06`, `LIF-8`). |
| `D10` | Keep the internal finding IDs and add this index (`P-9`). |

## Core, CLI, Monitor, Release (`F-01` to `F-21`)

| ID | Summary |
|---|---|
| `F-01` | Operator identity proof via a 0600 token file outside `ROLEKIT_HOME` (`GEN-6`). |
| `F-02` | All drills refuse a live home and run only in a sandbox (`GEN-2`). |
| `F-03` | Exit-2 refusals print a requirement ID and one valid command (`GEN-3`). |
| `F-04` | State transitions and refusals append an `events` row (`STO-3`). |
| `F-05` | Unauthenticated operator verbs require operator proof when `ROLEKIT_SESSION` is absent (`GEN-6`). |
| `F-06` | Every store table carries a non-empty `scope` column (`STO-2`). |
| `F-06a` | Door and origin tables enforce non-empty `scope` (`STO-2`). |
| `F-07` | Single role-key grammar parser with accurate `KEY-1`/`KEY-2`/`KEY-3` refusals. |
| `F-08` | Plan test names select a matching test under `cargo test`. |
| `F-09` | Acceptance and regression tests assert real behavior rather than weak substrings. |
| `F-10` | Monitor `beat` reads and updates state inside `BEGIN IMMEDIATE` to avoid duplicate alarms (`MON-5`). |
| `F-11` | Monitor `--needs-hands` records the exact episode event ID. |
| `F-12` | Quiet-hours suppression still increments `repeat_count` on `tick` (`MON-4`). |
| `F-13` | `tick --now` applies the injected clock consistently across all subsystems (`GEN-5`). |
| `F-14` | Fault-injection environment variables act on sandbox homes only (`GEN-2`). |
| `F-15` | `rolekit build` runs without `ROLEKIT_HOME` and refuses to overwrite ungenerated files (`GEN-1`). |
| `F-16` | Release workflow uses active runners, uploads archives only, and scopes `contents: write` to `publish`. |
| `F-17` | Commands documented in `docs/` and `examples/` run cleanly on a sandbox home. |
| `F-18` | Docs accurately describe `ROLEKIT_RUNNER` values and `desk-flood` steps. |
| `F-19` | `rolekit build --roster` applies roster role filtering and per-role overrides (`REL-5`). |
| `F-20` | Second-adopter script and CI run adapter conformance drills for both `fake` and `cli` (`REL-3`). |
| `F-21` | Monitor deadline math checks overflow on `interval_secs * late_after`. |

## Ledger, Origin, and Door Table (`F-22` to `F-37`)

| ID | Summary |
|---|---|
| `F-22` | Session idempotency keys live in a separate namespace from code-generated keys. |
| `F-23` | `delegate` binds child origin to the explicit parent order rather than the newest open row (`ORG-1`). |
| `F-24` | Parent role resolution uses the lease chain and preset parent links instead of suffix guessing. |
| `F-25` | Stale `one-way` waits route and alarm even after the parent acknowledges the ask (`DOOR-8`). |
| `F-26` | `delegate` routes through full spawn admission and keeps idempotent retries unchanged (`SPN-1`..`SPN-6`). |
| `F-27` | Delivery re-checks the active lease inside `BEGIN IMMEDIATE` and fences with `delivery_id` (`MSG-2`). |
| `F-28` | `answer` refuses closing a `one-way` ask without an owner approval origin (`DOOR-5`). |
| `F-29` | Missing-holder alarm fires once per role episode rather than once per queued row (`MSG-3`). |
| `F-30` | `rolekit set` accepts `--scope` so operator-bound leases carry their scope. |
| `F-31` | Unacknowledged delivered rows re-deliver once to a rotated holder (`MSG-1`). |
| `F-32` | `approval record` writes answer, approval, and outcome atomically in one transaction. |
| `F-33` | `leases::bind` refuses binding while a role key is `active` or `rotating` (`LSE-1`). |
| `F-34` | Idempotent `enqueue` runs inside a transaction so concurrent repeats return the first row. |
| `F-35` | `parse_duration` validates UTF-8 boundaries instead of panicking on non-ASCII input. |
| `F-36` | Sent payloads are copied into `<home>/payloads/` by content hash so paths stay immutable. |
| `F-37` | `DOOR-3` verifies real sandbox/preset conditions for `spawn-researcher` and `archive-ephemeral`. |

## Door Check, Guard, and Presets (`F-38` to `F-53`)

| ID | Summary |
|---|---|
| `F-38` | `rolekit-door` denies unsafe flags on read-only commands (`git fetch --upload-pack`, `gh pr create` order). |
| `F-39` | Runtime command guard shares the door check rules for protected branch pushes and rewrites. |
| `F-40` | Sessions cannot spoof `--from-role`, `--reply-to`, or `--scope` on guard/check commands (`VRB-1`). |
| `F-41` | `check` and `guard` compute real sandbox presence instead of assuming true (`DOOR-3`). |
| `F-42` | `check push` verifies the real branch and runs the full leak patterns (`GRD-4`). |
| `F-43` | Bare-spawn hook and door check deny `paseo run`, `paseo agent run`, and `paseo agent import` (`GRD-3`). |
| `F-44` | Sessions cannot pass `--roster` to override policy on `spawn` (`SPN-1`). |
| `F-45` | Mutating pool commands (`upsert`, `close`, `reopen`) are operator-only and write an `events` row. |
| `F-46` | Permission-prompt `BLOCKED` reporting preserves the observed call text across age checks (`PRE-2`). |
| `F-47` | One canonical door table drives both `rolekit-door` and CLI checks (`DOOR-9`). |
| `F-48` | Runtime `guard` deduplicates repeated denied commands into one `WAIT` ask row (`GRD-2`). |
| `F-49` | Code uses the door table's undo command in `decided`, ignoring caller-supplied undo overrides (`DOOR-4`). |
| `F-50` | Timestamp parser rejects non-ASCII input cleanly instead of panicking on byte slicing. |
| `F-51` | `spawn` resolves caller scope before `spawn_gate` and writes refusals to stderr. |
| `F-52` | Door table undo templates reference real `rolekit` subcommands (`DOOR-11`). |
| `F-53` | Denied command formatting single-quotes shell metacharacters (`~`, `*`, `?`, `!`, brackets). |

## Lifecycle and Spawn Admission (`F-54` to `F-65`)

| ID | Summary |
|---|---|
| `F-54` | `tick` rotates live holders that cannot take a turn (`LIF-1`). |
| `F-55` | Cold-start rotation passes the role state file and bounded handoff note (`LIF-2`, `LIF-3`). |
| `F-56` | Rotation respects scope when delivering open rows and writes delivery records (`MSG-1`, `MSG-6`). |
| `F-57` | Interrupted rotations stuck in `rotating` recover on the next `tick` (`LSE-1`). |
| `F-58` | Ephemeral auto-archive requires a `DONE` report from the current generation (`LIF-8`). |
| `F-59` | `tick` closes orphaned live sessions with no lease and propagates store errors (`LIF-5`). |
| `F-60` | Lifecycle test fixtures use generic `owner` labels with no personal names. |
| `F-61` | Pool WIP counts decrement when sessions retire or archive (`SPN-6`). |
| `F-62` | Roster loading preserves `provider_model_map` and defaults to `solo` consistently (`SPN-3`). |
| `F-63` | Runner spawn passes provider, model, options, permission preset, and prompt path (`PRE-1`). |
| `F-63a` | Cold rotation passes full spawn spec (provider, model, options, preset, prompt) (`PRE-1`). |
| `F-63b` | `CliAdapter::spawn` forwards provider, model, preset, and prompt path to child processes. |
| `F-63c` | `SPN-5` validates `permission_preset` against known presets, not roster role names. |
| `F-64` | `spawn` rejects keys in `rotating` and archives newly spawned sessions on store error (`LSE-1`). |
| `F-65` | `spawn` records a delivery record on the initial `delegate` message (`MSG-1`). |

## Adapters, Doctor, Outward, and Triage (`F-66` to `F-84`)

| ID | Summary |
|---|---|
| `F-66` | `ROLEKIT_RUNNER` selects `fake`, `cli`, or `paseo` end-to-end across CLI commands. |
| `F-67` | `PaseoAdapter` aligns child `ROLEKIT_SESSION` with the leased session identifier. |
| `F-68` | `rolekit doctor` reads live adapter capabilities, SQLite leases, desk stats, and stray session IDs (`ADP-4`, `STO-5`). |
| `F-69` | `rolekit doctor` compares embedded short SHA against repository `HEAD` by prefix match. |
| `F-70` | `rolekit doctor` reports a non-0600 `rolekit.db` as a release blocker inside its full report (`DSK-32`). |
| `F-71` | `PaseoAdapter` avoids writing raw call text into `messages.decided` (`STO-4`). |
| `F-72` | Adapter capability tables only mark verbs `detected` when a detector exists (`ADP-1`, `ADP-5`). |
| `F-73` | `CliAdapter` locks its registry, generates UUIDv4 session IDs, and archives safely (`RUN-2`). |
| `F-74` | `Paseo` replay adapter hides archived fixture sessions from `list`. |
| `F-75` | Adapter conformance drills verify `ROLEKIT_SESSION` propagation, exit detection, and `OUT-3`. |
| `F-76` | Runner version pin matches the exact version token rather than a substring. |
| `F-77` | Dirty working trees never report a tagged release in `rolekit doctor` (`REL-4`). |
| `F-78` | `Fake::observe` emits `permission_prompt` and `unsupported_model` events (`RUN-1`). |
| `F-79` | `outward probe` verifies real channel receipts rather than trusting typed text (`OUT-2`). |
| `F-80` | `outward approve` enforces operator authority and stores approval origin (`OUT-1`). |
| `F-81` | Outward sends transition state before channel I/O and block duplicate sends during `sending` (`OUT-3`). |
| `F-82` | Receipt state model and CLI share one transition machine with operator reconciliation (`OUT-3`). |
| `F-83` | `rolekit triage` scopes output to the caller's scope (`TRI-1`). |
| `F-84` | Triage summaries bind by group key and reject unsafe or malformed summaries (`TRI-2`). |

## Owner Desk (`F-85` to `F-109`)

| ID | Summary |
|---|---|
| `F-85` | `external_key` cannot collide with code-assigned `DESK-*` keys or overwrite another item (`DSK-39`). |
| `F-86` | `desk create` derives item scope from the caller's lease, ignoring payload scope (`DSK-33`). |
| `F-87` | `desk close` enforces caller/scope checks and notifies each waiter once (`DSK-27`, `DSK-38`). |
| `F-88` | `desk list` and `rolekit events` refuse sessions without an active lease rather than failing open (`DSK-33`). |
| `F-89` | Code computes `kind`, filter evidence, trigger checks, and lookup proof instead of trusting caller claims (`DSK-13`). |
| `F-89a` | `desk record-lookup` is operator-only so sessions cannot forge lookup proofs (`DSK-13`). |
| `F-89b` | Waiters on `origin_order_id` desk creates must be valid roster keys in the same scope (`KEY-4`, `DSK-33`). |
| `F-89c` | Code computes rank (`lead_secs`, `has_money`) and expiry (`expires_at`), not the creator (`DSK-34`). |
| `F-90` | Owner-desk filter metrics (`reached_owner_7d`, `defects`, `misses`) update on product view/override paths (`DSK-9`, `DSK-14`). |
| `F-91` | Roster schema accepts `desk` configuration so CLI commands and desk tools load one roster (`DSK-8`). |
| `F-92` | `desk_jobs.resolved` updates on completion and `depends_on` validates same-scope items (`DSK-24`, `DSK-38`). |
| `F-93` | `desk override` executes inverses, records advisor overrides, and enforces scope on observations (`DSK-16`, `DSK-23`). |
| `F-94` | `desk close` respects frozen dependents and clears recovery freeze when `RECOVERY-<key>` closes (`DSK-24`). |
| `F-95` | Client prose lives in scope-private payload files; the aggregate store keeps metadata only (`DSK-31`). |
| `F-96` | `rolekit drill desk-flood` runs all steps 1 to 8 including the 1 000-create flood. |
| `F-97` | Promoted desk items count against burst and daily inflow windows accurately (`DSK-6`, `DSK-7`). |
| `F-98` | Unknown option effectors classify as `one-way` on desk items (`DOOR-1`, `DOOR-6`). |
| `F-99` | Empty/unknown effectors are refused as filter evidence; `owner_topics` comes from the closed registry (`DOOR-10`). |
| `F-100` | Desk dedupe uses a unique constraint with unambiguous keys and valid role-key waiters (`DSK-3`, `VRB-3`). |
| `F-101` | Live turn-end outputs reach `desk check-turn`, and URLs with query strings do not trigger false question refusals (`DSK-26`). |
| `F-102` | `desk answer` requires a non-empty `--from-session` value and derives `from_role` from the roster's `owner_role` (`DSK-27`). |
| `F-103` | `tick` imports `parent_answered` ledger rows and runs scheduled desk housekeeping (`DSK-28`, `DSK-30`). |
| `F-104` | `desk advisor rule --direction widen` binds approval to exact slice, checks payload SHA-256, and consumes atomically (`DSK-17`). |
| `F-105` | Cost-ceiling reservations read configured ceilings and release when items close (`DSK-22`). |
| `F-106` | Re-opened items check all closes within the last 7 days and compute priority cleanly (`DSK-5`). |
| `F-107` | Refusals with missing scope still write an `events` row without failing store constraints. |
| `F-108` | Test helpers check live and exited wakes and append-only store constraints accurately. |
| `F-109` | Triage `GroupKey` includes scope so summaries never cross clients, and adapter reactions target `Active` leases only. |

## Follow-up Findings (`N-01` to `N-15`, `G-01` to `G-12`, `P-1` to `P-10`, `B-25b`)

| ID | Summary |
|---|---|
| `N-01` | `spawn` omits literal child session IDs from caller output (`STO-5`, `KEY-5`). |
| `N-02` | Pool mutations (`upsert`, `close`, `reopen`) write exactly one `events` row (`STO-3`). |
| `N-03` | Commands other than `init` refuse an uninitialized `ROLEKIT_HOME` without creating `rolekit.db`. |
| `N-04` | `PaseoAdapter` persists delivery IDs on disk across process restarts (`MSG-2`). |
| `N-05` | `rolekit decided` scopes output to the caller's scope (`DSK-33`). |
| `N-06` | Repeat `ask --idempotency-key` preserves the original payload file and hash. |
| `N-07` | Corrupt or unreadable door tables report an error and exit 1 without breaking `Roster::load`. |
| `N-08` | `rolekit check` is pure and does not write `messages` rows (`GRD-1`). |
| `N-09` | Context-budget observation calls `inspect_detail` on non-fake runners (`LIF-8`). |
| `N-11` | Rotation delivers open rows via `deliver` with delivery IDs, payload paths, and `ack` lines (`MSG-2`). |
| `N-12` | `doctor` checks the latest lease generation including `retired` rows when finding orphan sessions. |
| `N-13` | `outward reconcile --result not-sent` resets `alarmed` so a subsequent timeout alarms again (`OUT-3`). |
| `N-14` | `tick` prints `ALARM OUT-3` once per uncertain outward send episode. |
| `N-15` | Desk cap checks count arrivals per scope so one client cannot starve another (`DSK-6`, `DSK-7`). |
| `G-01` | `init --sandbox` refuses an existing live store and sessions cannot run `init` (`GEN-2`, `GEN-6`). |
| `G-02` | `operator init` enforces `ROLEKIT_HOME` and canonicalizes paths against symlink escapes (`GEN-1`, `GEN-6`). |
| `G-03` | `list`, `resolve`, and `set` do not swallow `stopped-no-report` or `vacant` alarms before `tick` (`MSG-5`, `LIF-7`). |
| `G-04` | Repeat `ask --idempotency-key` returns the existing row before re-classifying new options. |
| `G-05` | `pending`, `current_parent`, `ack`, and `answer` filter ledger rows by scope (`MSG-6`). |
| `G-06` | Ephemeral `done_when` comes from the roster and persists onto leases so `tick` can auto-archive (`LIF-8`). |
| `G-07` | `LeaseRow` handles nullable `spawned_by_role`/`reply_to_role` from operator `set` bindings. |
| `G-08` | `spawn` enforces `kind` and `area_required` on target role keys (`KEY-4`). |
| `G-09` | Door check denies `git checkout -B` and `git switch -C` targeting protected branches. |
| `G-10` | `PaseoAdapter` implements `set_labels` via `paseo agent update --label` so retired roles clear labels. |
| `G-11` | `PaseoAdapter` lists archived agents (`-a`) for idempotent archive/inspect and fails closed on store errors (`ADP-2`, `ADP-3`). |
| `G-12` | `docs/failure-catalog.md` names all three offline adapters (`GEN-2`) and `docs/limits.md` includes `delegate`. |
| `P-1` | Public git history and remote branch cleanup decision. |
| `P-2` | `scripts/leak_scan.py` ships only generic regex patterns with no owner-specific term list. |
| `P-3` | Public plans and tests carry no private shim names or internal consolidation filenames. |
| `P-4` | CI and release workflows install `components: clippy` explicitly. |
| `P-5` | `docs/runbook.md` sets `ROLEKIT_HOME` before calling `rolekit doctor`. |
| `P-6` | Docs match runtime behavior for `desk-flood` steps 1 to 8 and `ROLEKIT_RUNNER`. |
| `P-7` | Quickstart and runbook include `rolekit pool upsert` before `rolekit spawn`. |
| `P-8` | `release.yml` names no unconfigured GitHub environment and `docs/runbook.md` documents release approval. |
| `P-9` | `docs/finding-ids.md` indexes internal finding IDs referenced in source and test comments. |
| `P-10` | `plans/review-findings.md` uses generic `reviewer A\|B\|C` aliases instead of internal names. |
| `B-25b` | Receipt model transitions `Approved` back to `PendingApproval` on revision update (`OUT-1`). |

## Council Round 5 (`H-01` to `H-20`, `P-11`, `D11`, `D12`)

| ID | Summary |
|---|---|
| `H-01` | `operator init` refuses to replace a token already on record unless the current token proves the caller (`GEN-6`). |
| `H-02` | A set `ROLEKIT_SESSION` resolves to a real lease before dispatch; `status`, `pool list`, and `spawn` refuse an unknown session (`GEN-6`, `DSK-33`). |
| `H-03` | A blank or whitespace `ROLEKIT_SESSION` is not a session: the central gate and admission refuse it (`GEN-6`, `LSE-3`). |
| `H-04` | The operator token path is anchored to the current directory and resolved through symlinks before the `ROLEKIT_HOME` containment test (`GEN-6`). |
| `H-05` | `tick` prints `CLOSED <role key> generation <n>` without raw session IDs (`STO-5`). |
| `H-06` | `origin_of_row` and `latest_origin_for_role` match `scope` as well as `to_role` (`MSG-6`, `ORG-2`). |
| `H-07` | Desk admission runs the waiter scope check whenever `origin_order_id` is present, with or without a trigger (`DSK-33`, `KEY-4`). |
| `H-08` | `main()` writes the `refused` row for `Ok(2)` exits too, except for pure commands (`STO-3`, `GRD-1`). |
| `H-09` | `operator init` writes an `events` row and stamps `set_at` from the CLI clock (`STO-3`, `GEN-5`). |
| `H-10` | `delegate` enforces `kind` and `area_required` on the target role key (`KEY-4`). |
| `H-11` | The child brief of `delegate` carries the fixed `rolekit report --status` line exactly once (`SPN-7`). |
| `H-12` | Door check denies `checkout`/`switch --track`, `switch -- main`, and `branch -m`/`-C` forms that target a protected branch. |
| `H-13` | `archive_role` lists children within the parent's scope only. |
| `H-14` | `tick` uses the roster `done_when`, not the lease copy (`LIF-8`). |
| `H-15` | `FileRoster::parent` resolves a solo `task-worker` to `owner-desk` and keeps area parts for area-required parents (`KEY-4`). |
| `H-16` | An empty `last_assistant_message` falls through to `transcript_path` instead of exiting 0 (`DSK-26`). |
| `H-17` | The `preset` alias is exempt from the session gate, and `tick --now` names the same requirement id as SECURITY.md (`GEN-5`, `GEN-6`). |
| `H-18` | Shadow refusals carry a requirement id and a valid command (`GEN-3`). |
| `H-19` | `dsk_09` asserts the computed `inflow_ceiling` value, not a loose substring. |
| `H-20` | Roster build validates `model` against the provider catalog even when `provider` is explicit. |
| `P-11` | Personal e-mail addresses in public commit author metadata are an owner decision (`D11`). |
| `D11` | Owner decision: accept past commits that expose the personal e-mail and enable private e-mail before the next web merge (`P-11`). |
| `D12` | Owner decision: `operator init` with a token on record refuses unless the current token proves the caller; recovery is a documented `sqlite3` delete (`H-01`). |
