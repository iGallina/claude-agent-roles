# rolekit Build Plans

Summary: Six phased implementation plans for `rolekit`, from the standalone liveness monitor (Phase 1) to release binaries and the clean-machine stranger test (Phase 6). Every phase ships offline drills, a live verification bar, and the exact legacy tools it retires in the same change.

**Each phase ships working code, passing offline drills, and explicit retirement of the mechanism it replaces.** Phase 0 covers pre-kit fixes in existing operator tooling and rule text (settling two-way doors without owner approval and quoting owner words verbatim), and it lives outside this repository.

## Phase Map

| Phase | Plan | Ships | Retires (same change) | Exit test |
|---|---|---|---|---|
| 1 | [phase-1-monitor.md](phase-1-monitor.md) | Repo `SPEC.md`, `plans/phase-*.md`, fresh `crates/rolekit`, fake runner, isolation guard (`P9`), Monitor (`C3`), readers and CI billing `beat` | `readers_watch.py`, reader-to-AM wakes, `watched.json` supervisor ids | `rolekit drill blind-reader`. 7 days live: each outage alarms once |
| 2 | [phase-2-ledger.md](phase-2-ledger.md) | Leases and Ledger (`C2`, `C4`), role addressing (`R1`), `report`/`ask`/`answer`/`escalate`, door classifier + `PROCEED`/`WAIT` (`R2`, `R3`) + door table, immutable `origin` (`R4`) | Per-id JSONL queues, `paseo-inbox.py` (shadow first), hard-coded session ids, `assignments.json` | `rolekit drill lost-reply`. Replay of the 3 audited cases: two-way -> `PROCEED` with 0 owner touches, deploy -> `WAIT`, one approval reaches the worker |
| 3 | [phase-3-lifecycle.md](phase-3-lifecycle.md) | Lifecycle (`C5`): cold-start rotation and archival by `tick` and operator (`R6`) | `rotate.py`, closer rule table, `rotations.jsonl` | `rolekit drill replace-holder`. Cold rotation of a live Project Manager in a sandbox |
| 4 | [phase-4-spawn.md](phase-4-spawn.md) | Spawn door and guards (`C6`, `C7`, `R7`), permission presets per role from the door table (owner config gate) | `profile-run`, bare `create_agent` side door, legacy temporary spawn allowances | `rolekit drill spawn-gates`. One unattended builder night with 0 prompts for two-way commands |
| 5 | [phase-5-desk-adapter.md](phase-5-desk-adapter.md) | Owner Desk (`rolekit desk`, build last) in shadow beside legacy lists with cursor and rollback, Paseo and plain-CLI adapters + `doctor` (`C13`, `C8`), triage grouping (`C11`), receipt check (`C12`) | `blocked.json`, legacy hand-maintained owner-decisions file, `later.json`, `staging.jsonl`, `decisions-check.py`, Sub-Triage owner path (each only after shadow match) | `rolekit drill desk-flood` (1 000 creates from 20 roles stay within caps, every refusal logged). `rolekit drill adapter --fixture paseo`. One week in shadow with defects and misses reported. Advisor slices stay in shadow until 20 tickets at >= 95% agreement |
| 6 | [phase-6-release.md](phase-6-release.md) | Docs (`C14`: runbook, adapter guide, limits, anonymized catalog), prompt generation (`C10`), `presets/solo.json` default and `presets/six-roles.json`, tagged release binaries, second-adopter test | `scripts/build.py` (once `rolekit build` replaces it) | A stranger runs all drills from the README with no account and no model |

## Verification Pipeline

Every phase follows the same delivery gate before merge:

1. Open one spec issue linked to the phase file.
2. Build in a clean worktree test-first with `ROLEKIT_HOME=$(mktemp -d)`, fake runner, injected clock, and no network.
3. Run the phase drills as the verifier's first step on the exact commit head.
4. Run `python3 scripts/leak_scan.py` and existing repo tests before every push.
5. Merge, install the tagged binary, and pass one drill on the installed copy (P11).
