# Changelog

All notable changes to `rolekit` are listed here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/). The CLI is version 0.x: a minor release can change behavior.

## [Unreleased]

### Added

- The digest rules (`rolekit::digest`): one row per message, grouping at render, a timing table, riding reports, one second call, closes before delivery, the stale-tick fallback, the stuck-coordinator and unanswered-prompt rules, and an optional model that only joins and titles. `rolekit digest replay --timeline <PATH>` runs a timeline offline.
- The live digest, on only with a `digest.json` in the home: `rolekit digest tick` and `rolekit digest fallback`, the `[watch]` door for coordinator stops, the stuck and unanswered feeds of the `paseo` adapter, pull request states through `gh`, and `answer --closes` / `--keep-open`. `deliver` and rotation leave the rows of the digest role to the job. Job files and the runbook section are in `templates/digest/` and `docs/runbook.md`. A `paseo send` now has a 150 s time limit.
- The chain (`rolekit chain start`): worker, reviewer, an optional final reviewer, a fix loop of at most three rounds, and one report with a verdict to the owner. `tick` moves it; each step has a provider, a model and a deadline. The children pass the same admission as a `delegate` and take a pool slot; `rolekit chain cancel` lets the owner stop a chain.

## [0.1.0] - 2026-12-05

First release. `rolekit` is the code-controlled CLI of the six-role chain ([SPEC.md](SPEC.md)).

### Added

- Role keys: `role+scope` names, one holder per key, the lease of a session and its `ROLEKIT_SESSION` id.
- The ledger: a SQLite store with an append-only `events` log.
- Leases, rotation and archive: `rotate` and `archive` keep one holder per key and never strand a message.
- Spawn admission: pools with a work-in-progress limit, scope and provider checks, and `closed until <T>` when a pool has no capacity.
- The Owner Desk: dedupe key, caps and an inflow ceiling, advisor promotion, a typed executor and an owner view with expiry.
- The door crate (`rolekit-door`): a classifier for tool calls with a two-way and one-way table.
- `rolekit`: `require_approval` rows (`src/presets/mod.rs`) and receipts for outward sends (`src/receipt/`).
- Operator proof: a token file outside `ROLEKIT_HOME` whose SHA-256 the store keeps; `rolekit operator init` creates it. Sandbox homes need no token.
- Adapters: `fake` for offline runs, `paseo` and a generic CLI adapter, with an adapter guide in `docs/`.
- Presets: `presets/solo.json` and `presets/six-roles.json`, and `rolekit presets generate`.
- `rolekit build`: generates the role prompts and the roster block of `PROTOCOL.md` from `roles/*.md`; `build --check` fails on a difference.
- Drills that run offline: `blind-reader`, `lost-reply`, `door-replay`, `replace-holder`, `spawn-gates`, `closed-pool`, `desk-flood`, `bad-summarizer` and `adapter`.
- `rolekit doctor`, a monitor with `beat` and `tick`, a runbook and an anonymized failure catalog.
- CI on each push (tests, clippy, Python tests, leak scan, `build --check`, second-adopter script) and a release workflow for a tag `v*`.

### Known limits

See [docs/limits.md](docs/limits.md) and [SECURITY.md](SECURITY.md). A caller that can write `rolekit.db` with another tool passes each rule; run agents in an OS sandbox or under another account.

[0.1.0]: https://github.com/iGallina/claude-agent-roles/releases/tag/v0.1.0
