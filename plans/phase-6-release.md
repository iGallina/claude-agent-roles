# Phase 6: Docs, Default Presets, Release Binaries, and Second-Adopter Test

Summary: Package `rolekit` for public adoption with complete documentation (`C14`), generated role prompts (`C10`), `presets/solo.json` as the default topology, tagged release binaries, and a clean-machine second-adopter verification.

**Phase 6 proves that any stranger can install `rolekit` from the README and pass every offline drill with zero accounts and zero models.**

## Scope

| Area | Deliverable |
|---|---|
| `C14` documentation | Ship `docs/runbook.md`, `docs/adapter-guide.md`, `docs/limits.md`, and an anonymized `docs/failure-catalog.md` with zero client, host, account, or secret terms. |
| `C10` prompt and protocol generation | Implement `rolekit build` to generate `PROTOCOL.md` and harness role prompts from `roster.json` and spec data (`R8`). Remove prose rules once code enforces them. |
| Default presets and examples (Decision 7) | Ship `presets/solo.json` (default: owner-facing role, Worker, Researcher), `presets/six-roles.json`, `examples/two-roles/`, and `examples/six-roles/`. Keep private rosters outside this repository under `$XDG_CONFIG_HOME` or `$HOME/.config/`. |
| CI and tagged release binaries | Ship `.github/workflows/ci.yml` (`cargo test`, all offline drills, Python tests, `scripts/leak_scan.py`) and `.github/workflows/release.yml` publishing tagged static binaries (owner release gate). Fix `LICENSE` header if needed so SPDX detection reports MIT cleanly. |
| Second-adopter test | Run a clean-machine test following only `README.md` with no private config, no model API key, no account, and no network access during drills. |

## What It Retires

- None for live operator tools (`scripts/build.py` retires once `rolekit build` replaces it and passes packaging parity tests).

## Dependencies

- Phases 1 through 5 ([phase-1-monitor.md](phase-1-monitor.md), [phase-2-ledger.md](phase-2-ledger.md), [phase-3-lifecycle.md](phase-3-lifecycle.md), [phase-4-spawn.md](phase-4-spawn.md), [phase-5-desk-adapter.md](phase-5-desk-adapter.md)).
- Owner gate to publish tagged release binaries.

## Acceptance Test: Stranger Test from a Clean Machine

Verbatim requirement from the plan:

> A stranger runs all drills from the README with no account and no model.

Verification steps executed on a clean machine (or clean container) with no private credentials, no model provider keys, and no network access after fetching the release binary or source tarball:

1. Download or build `rolekit` following `README.md` only.
2. Verify `presets/solo.json` loads as the default topology with zero private config files.
3. Run `ROLEKIT_HOME=$(mktemp -d)` with the fake runner and injected clock.
4. Run `cargo test` (from source) and execute every drill listed in the README: `rolekit drill blind-reader`, `rolekit drill lost-reply` (plus the 3-case door/origin replay), `rolekit drill replace-holder`, `rolekit drill spawn-gates`, `rolekit drill desk-flood`, `rolekit drill adapter --fixture paseo`, and `rolekit drill bad-summarizer`.
5. Assert every drill exits `0`, `rolekit doctor` prints the embedded git SHA and verb capability matrix, and `python3 scripts/leak_scan.py` reports `leak-scan: 0 hits`.

## Exit Test

1. Offline stranger test passes on a clean machine with `ROLEKIT_HOME=$(mktemp -d)`, fake runner, injected clock, no account, no model, and no network.
2. Tagged release workflow builds and publishes reproducible binaries and passes `ci.yml` + `scripts/leak_scan.py`.
3. Live fleet runs a tagged release binary rather than a working tree checkout (`SPEC.md` Section 14).
