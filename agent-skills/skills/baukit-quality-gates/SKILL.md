---
name: baukit-quality-gates
description: Select, configure, run, and diagnose a generated Baukit product's standard or strict quality profile. Use when choosing `--quality strict`, editing the manifest's quality declarations, reproducing generated CI, or interpreting a quality-gate failure.
---

# Work with Baukit quality gates

Read `baukit.toml`, `CLAUDE.md`, `scripts/quality-gate.sh` if the product is strict, and `.github/workflows/ci.yml` before changing a gate. The manifest owns thresholds, OpenAPI consumers, critical paths, and the full-stack E2E opt-in. The generated guide states which commands apply to the selected capabilities.

## Choose a profile

Use the standard profile for prototypes or products that do not yet have the required native, browser, Docker, and Rust coverage tooling. It keeps the ordinary generated checks.

Use `baukit new ... --quality strict` when every enabled capability must pass its production checks on each change. Strict is a blocking profile. Do not turn a failed check into a skip because a local tool is missing.

Keep `quality.full_stack_e2e = false` until the product has a deterministic `scripts/full-stack-e2e.sh`. External services, credentials, cleanup, and test data belong to that product-owned script.

## Run before pushing

From the product root:

```sh
baukit doctor
sh scripts/quality-gate.sh
```

Set `BAUKIT_BASE_REVISION` to the pull request base commit when the local branch cannot resolve `origin/main`.

The strict runner starts its lanes in parallel. A lane stops at its first failure and the others run on, so one run can report several failures. Each lane writes `.quality-gate/<lane>.log`. `sh scripts/quality-gate.sh --plan` prints what a run would do, and `docs/quality-gate.md` explains each step.

Use the smallest run that answers the question:

| Command | When |
|---|---|
| `sh scripts/quality-gate.sh --only rust-clippy,rust-tests` | Rerun failed steps. It runs the steps they depend on too, and a pass counts for the next full run. |
| `sh scripts/quality-gate.sh --affected origin/main` | While working on a branch. It runs the steps that the changed files select. |
| `sh scripts/quality-gate.sh` | Before a merge. It first fetches `main` and exits 2 when `HEAD` does not contain it. |
| `sh scripts/quality-gate.sh --tier release` | Before a release. It adds the steps under `[quality.tiers] release_only`. |

`sh scripts/quality-gate.sh --step NAME` runs one step alone and stores nothing. On a clean tree the gate skips a step that already passed on the same inputs and prints `cached (passed at <sha>, <age>)`. A wrong cached pass is a bug in the step's inputs, so fix `[quality.affected]` and do not reach for `--no-cache`.

`[gate.remote.STEP]` in `baukit.toml` allows a step to run on another host while this one is busy. The log then says `passed on HOST` or `failed on HOST`, and the reports of a failed step stay on that host. `lost HOST` means the connection broke, so rerun the step with `--only`. `BAUKIT_GATE_REMOTE=off` runs everything here. Never write a host name into the repository.

A run over `[quality.gate_budget_minutes]` prints a warning with the slowest lane and its steps, and still passes. A lane over `[quality.lane_budget_seconds]` fails only with `enforce = true`. Make the slow step faster before you raise a budget. When the `mutants` step prints `deferred to nightly`, it tested nothing: run `make mutants-diff` yourself.

A standard product has no `scripts/quality-gate.sh`. With a backend, run `make check` there. Then run the other commands of `.github/workflows/ci.yml`.

## Read failures

- Coverage failures name the measured line percentage and threshold from `quality.backend_coverage_lines`. Add tests for missed behavior or make a deliberate manifest change. Do not exclude product modules to move the number.
- Migration failures mean a file present at the base revision was modified, deleted, or renamed. Restore it and add a forward migration.
- OpenAPI failures mean the schema or a path in `openapi.consumers` changed after regeneration. Regenerate all consumers, inspect the contract change, and commit the intended files.
- Browser failures include Playwright traces and reports. Reproduce the named project. Geometry and console-warning failures are product bugs unless the product-owned QA configuration documents a narrow exception.
- Critical-path failures use the spec files in `quality.critical_paths` and repeat them on both WebKit projects. Fix intermittent state, timing, or cleanup instead of lowering `quality.webkit_repeats` without a product decision.
- Native failures occur after a clean Expo prebuild. Treat missing config-plugin output, iOS bundle errors, and Android compiler errors as dependency or app-configuration failures.
- Observability failures mean a dashboard, rule, or query references a metric outside the Baukit and product vocabularies. Register the product metric or correct the query.

- `baukit check`, clippy and eslint failures mean the code breaks a shared rule. Fix the code with the `baukit-code-conformance` skill. Do not add a suppression or raise a number in `baukit-check.toml` to get green.

When a tool is missing, install it with `mise install` and run the step again. If the step cannot run on this machine, as with iOS on Linux, say so in the report and name the CI job that covers it. Check with `gh run list --commit "$(git rev-parse HEAD)"` that this job ran. A step that ran nowhere did not pass.

## Bless snapshots only after reading every diff

A snapshot test fails when the output changed. Blessing it (accepting the new output) turns whatever the code now prints into the expected result, so a bless without reading is a deleted test.

1. Run the failing suite without updating: `INSTA_UPDATE=no cargo test` for insta, `jest --ci` or `vitest run` for TypeScript. A missing snapshot then fails instead of being written.
2. Read every changed snapshot as a diff: `cargo insta review` (or `cargo insta pending-snapshots` and the `.snap.new` files), `git diff -- '*.snap'` for Jest and Vitest.
3. For each hunk, name the code change that explains it. A hunk you cannot explain is a bug or an unstable value (a timestamp, a UUID, a map order). Fix that first: redact it with an insta redaction or a fixed clock, never by blessing it.
4. Accept only then: `cargo insta accept`, `jest --ci -u` for the named test file, `vitest run -u` for the named file. Never update every suite at once.
5. Commit the snapshot with the code that changed it, and say in the commit message why the output changed.

`cargo insta test --unreferenced=reject` fails on a snapshot no test reads anymore; delete those files instead of keeping them. `baukit check snapshots` fails a snapshot over 200 lines, one that holds an unredacted timestamp or UUID, `toMatchSnapshot` on a rendered component tree, and a Jest script without `--ci`. Split or narrow the snapshot; do not suppress the rule. The guide page `<baukit>/docs/guide/snapshots-and-contracts.md` covers when to use a snapshot at all.

## Test stateful code against a model

When a gate failure or a bug report comes down to an order of calls (a retry after a timeout, a release before a consume), an example test for that one order leaves the next one open. Write a model-based test with the `baukit-model-based-testing` skill: it compares the component with a small reference model over random sequences and shrinks a failure to the shortest one. Run it against the memory and the real adapter of the port, the real one under `--include-ignored`.
