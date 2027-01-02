# ADR 0013: Code rules live in baukit check, and products inherit the same rules

## Status
Accepted, 2026-11-27.

## Context

Rules in a README drift. Agents and people both skip rules nobody checks, and per-repo linter
configs get loosened one suppression at a time. Products generated from baukit need the same
rules as baukit itself, or the templates would ship code that baukit's own gate rejects.

## Decision

`baukit check` in `cli/src/check/` runs these rules, listed by `all_rules` in `mod.rs`:

- `lints`: crates set clippy levels at least as strict as `lint/rust/lints.toml`. That covers
  `unwrap_used`, `expect_used`, `panic`, `indexing_slicing`, the lossy cast lints and
  `allow_attributes_without_reason`, which `-D warnings` turns into errors. Members inherit them with
  `[lints] workspace = true`. `clippy.toml` sets `too-many-lines-threshold` to 80 or less and lists
  `disallowed-methods`. ESLint configs import `@baukit/eslint-config`.
- `file-size`: Rust files stay at 1000 lines or less, TypeScript at 500. The allowlist in
  `baukit-check.toml` may not grow.
- `portable-paths`: no path component is a Windows device name such as `nul.rs`, ends in a space
  or a dot, or holds a character Windows forbids. go-git, and so Flux, refuses to clone such a repo.
- `suppressions`: every suppression names a reason, `@ts-ignore` is forbidden, and the counts in
  `[suppressions.max]` only go down. It rejects bulk suppression: `eslint-suppressions.json`,
  `--suppress-all`, clippy `-A` or `--cap-lints` in gate scripts, lints set to `allow`, ESLint rules
  turned off outside `@baukit/eslint-config`, and golangci `disable` settings.
- `patterns`: ast-grep rules in `lint/ast-grep/rules/`, for example `rust-raw-http-client`,
  `rust-secret-debug`, `rust-sql-unscoped-by-id`, `ts-double-cast` and `ts-token-web-storage`.
- `agent-docs`: the shared block in `CLAUDE.md` equals `lint/agent-rules.md`, and `AGENTS.md` is a
  symlink to it.
- `observability`: dashboards, alerts and recording rules use only catalog metric names.
- `template-files`: template-owned files match their hashes.
- `fuzz-lockfile`: a strict product does not commit `backend/fuzz/Cargo.lock`.
- `web-image-inputs`: files under `web/` that `pnpm build` reads do not import relative paths outside `web/` unless the web image copies them.
- `job-write-fence`: a backend with fenced writes and job handlers opens the scope for writes of jobs.
- `test-programs`: every Rust file under `tests/` and `src/` is compiled. A crate with more than ten integration test
  programs gets a note, not a failure.
- `login-theme`: every text of a Keycloak login theme has a contrast of 4.5:1 or more in light and in dark.
- `proofs`: proof headers match the code, Kani harnesses call the function they guard, and products
  stay within the proof caps of [ADR 0027](0027-verification-strategy.md).
- `security`: `axum::serve` gets connect info, bin crate merges sit inside the rate limiter, the ops
  service is `ClusterIP`, and CORS origins are https outside local config and never `null`. Manifests
  mount secrets as files without `subPath`, projected ServiceAccount tokens name an audience and live
  an hour at most, and database URLs outside local stacks set `sslmode=verify-full`. Image builds run
  Cargo where it reads the `.cargo/config.toml` of the manifest. A product with sign-in calls the two
  access probes below.

`lint/agent-rules.md` is the prose version that agents read. Not every bullet has a rule:

- "Done means the gate passed" is checked by the gate, not by `baukit check`.
- Domain code free of frameworks is a template shape ([ADR 0009](0009-hexagonal-generated-backend.md)).
- `cargo deny`, `osv-scanner` and actions pinned by SHA are gate steps, not `baukit check` rules.
- Threat model upkeep and "never log a token" have no check.

The `observability`, `template-files`, `fuzz-lockfile`, `test-programs`, `login-theme`, `portable-paths` and the ops, CORS, manifest and image parts of
`security` have no bullet in `lint/agent-rules.md`.

### Which access probes the check requires

`baukit-test` has three suites that read the product's OpenAPI document. Each proves something the
others do not:

- `assert_cross_tenant_denied` calls each route with an id as a second user with the first user's ids.
  It expects a denial, and proves that no body leaks the first user's data and that the data is
  unchanged.
- `assert_auth_negative_suite` sends expired, foreign and forged tokens to each signed-in route and
  expects 401.
- `assert_permission_table` compares the status of each caller on each route with a table that people
  review. It sends valid tokens or none, so it proves nothing about forged ones, and it looks only at
  the status.

`security` requires the first when a signed-in route has an id in its path, and the second when any
route needs sign-in. The table stays optional. Its denials for a second user repeat the first suite, and
its benefit is the review of roles, which a product without roles does not need. A product that has the
table still needs the other two.

The rule reads `[openapi] schema` of `baukit.toml` for the routes and looks for calls in the Rust code.
A comment, a string or an unused import is no call. It does not prove that the test runs or that its
exclusions are right, because only the test can. A product without `[capabilities] auth` has one shared
credential, so no second user and no issuer exist to test with, and the rule skips it.

## Enforced by

- Gate step `baukit-check` runs `baukit check --root .` on baukit itself.
- Generated products run the same command in their gate.
- `cli/tests/check.rs`, `check_observability.rs`, `check_security.rs` and `check_template_files.rs` test
  each rule against failing inputs.

## Consequences

A rule exists once, in code, and baukit and every product run the same version of it. Raising a
suppression budget needs a change to `baukit-check.toml` that a reviewer sees. Rules without a check
remain in the prose list and can drift.

## History

- 2026-11-07, commit `62a42572`: `baukit check` with `lints`, `file-size`, `suppressions`,
  `patterns` and `agent-docs`.
- 2026-11-07, commit `68649dce`: `observability` and `template-files`.
- 2026-11-08, commit `185ce4b6`: bulk suppression forbidden.
- 2026-11-19, commit `9e4171e1`: `fuzz-lockfile`.
- 2026-11-25, commit `a8dad46e`: `security`.
- 2026-12-12, commit `95e0c184a`: `security` reads manifests and Dockerfiles and requires the access
  probes.
- 2026-12-13: `test-programs`.
- 2026-12-15: `portable-paths`.
- 2026-12-22: `test-programs` fails on a test or source file that nothing compiles.
- 2026-12-22: `login-theme`.
