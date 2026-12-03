# Phase 6: docs, default preset, release and second-adopter test

Summary: Phase 6 makes `rolekit` usable by a person who has only this repository. It ships docs, `presets/solo.json` as the default roster, tagged release binaries, and a test from a clean machine.

**Phase 6 proves that a stranger can install `rolekit` from the README and pass each drill with no account and no model.** Each test and each drill runs offline: `ROLEKIT_HOME` from `rolekit init --sandbox`, the `fake` adapter, an injected clock, no network. Names and requirement IDs come from [SPEC.md](../SPEC.md). Where this file and `SPEC.md` differ on a name or a requirement, `SPEC.md` wins.

## Scope

| Area | Deliverable |
|---|---|
| Docs (C14) | `docs/runbook.md`, `docs/adapter-guide.md`, `docs/limits.md`, and an anonymized `docs/failure-catalog.md`. |
| Presets | `presets/solo.json` (default: one owner-facing role, Worker, Researcher), `presets/six-roles.json`, `examples/two-roles/`, `examples/six-roles/`. A private roster stays outside this repository. |
| CI and release | `.github/workflows/ci.yml` and `.github/workflows/release.yml` with tagged static binaries. Each published release is an owner gate. |
| Prompt generation (C10) | `rolekit build` generates `PROTOCOL.md` and the role prompts from the roster (`REL-5`). `scripts/build.py` and the Python tests stay until `rolekit build` gives the same output. |
| Second-adopter test | The drill below. |

## Retires

Nothing.

## Dependencies

- Phases 1 to 5.

## Test: second adopter on a clean machine

The plan requires: a stranger runs each drill from the README with no account and no model.

The machine has no private file, no model key and no account. It has no network after the download of the binary or the source.

1. Download or build `rolekit` from `README.md` alone.
2. Set `ROLEKIT_HOME` to a fresh temporary directory. Run `rolekit init --sandbox`. `presets/solo.json` loads as the roster with no other file. Then load `presets/six-roles.json`.
3. Run `cargo test` (from source) and each drill: `blind-reader`, `lost-reply`, `door-replay`, `replace-holder`, `spawn-gates`, `closed-pool`, `desk-flood`, `adapter --fixture paseo`, `bad-summarizer`. Each exits `0`.
4. Run `rolekit doctor`. It prints the embedded SHA and the capability level of each verb.
5. Run `python3 scripts/leak_scan.py`. It prints `leak-scan: 0 hits`.

## Requirement tests

| ID | Test |
|---|---|
| REL-1 | Second-adopter test steps 1, 3 and 4 |
| REL-2 | Second-adopter test step 2 |
| REL-3 | `ci.yml` run on the release commit, and second-adopter test step 5 |
| REL-4 | Exit test 3 |
| REL-5 | `cargo test build::protocol_and_prompts_from_roster` |
| REL-6 | `cargo test docs::required_files_exist` |

## Exit test

1. The second-adopter test passes.
2. The release workflow builds the tagged binaries after `ci.yml` and the leak scan pass.
3. `rolekit doctor` on the live fleet shows a tagged release, not a working tree.
