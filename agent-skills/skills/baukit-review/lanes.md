# Review lanes

Give each lane agent its section, the scope, the tool output from step 2 and the finding format. Each lane
reads code and runs read-only commands. Skip a check whose subject the repo lacks (no backend, no mobile app)
and say so. In baukit itself the product checks map to the code that generates them: templates, the gate
scripts under `templates/common/__strict__/scripts/`, CI workflows and the crates products call.

## adoption

Hand-rolled code where a baukit crate or package already does the job.

- Read [adoption-catalog.md](adoption-catalog.md). For each entry, search the scope for code that does what
  the unit does without using it: a raw `reqwest::Client`, a local retry loop, a homemade rate limiter, a
  local type guard, a token store in `localStorage`.
- The evidence command is a `grep -rn` or `rg -n` that prints the hand-rolled lines. The acceptance command
  is the same search returning nothing plus the tests of the touched module.

## maintainability

- `baukit check file-size suppressions lints` output. `file-size` counts only Rust and TypeScript; list Python
  and shell files over 1000 lines with `wc -l` yourself.
- Functions with deep nesting, long parameter lists or mixed I/O and domain logic. Domain code that imports a
  framework or does I/O without a port.
- Duplicate logic in two places that will drift. Dead code the compiler or linter misses (unused exports,
  unreachable branches).

## security

- The threat model (`docs/threat-model.md` or the repo's equivalent) lists every route group, webhook,
  integration, queue and upload in scope. A boundary without a row is a finding.
- The suites from the `baukit-security-testing` skill exist for each boundary: cross-tenant denial per route
  that takes an id, fuzz targets for decoders of untrusted bytes, SSRF tests for outbound URLs, limit tests.
- SQL on tenant data puts the owner in the `WHERE`. Every route sits inside the rate limiter. Outbound HTTP
  goes through `baukit-egress`. Secret types do not derive `Debug`. Browser code keeps tokens out of storage.
- `baukit check security security-txt policy` output.

## reliability

- Every outbound call has a timeout, a bounded retry with backoff and, for a dependency that can be down, a
  circuit breaker (`baukit-resilience`).
- Handlers and jobs that can run twice are idempotent: an idempotency key, a unique constraint, or a claim.
- Jobs go through the outbox (`baukit-jobs`), not a spawned task that dies with the process.
- `baukit check continuity` output, and readiness checks for each backing service.

## correctness

- Critical paths (money, authorization, idempotency, parsers, erasure) have a model or a proof where the
  `baukit-critical-proofs` and `baukit-model` skills say they need one. `baukit check proofs model-traces`
  output.
- Each fail case of a changed function has a test: invalid input, not found, conflict, timeout, a second
  principal.
- Run the tests of the changed packages and record failures as findings with the test command as evidence.
  For `all` or a diff that spans many packages, cite the gate's test steps from step 2 instead, and run only the
  narrow test that confirms a suspicion.

## observability

- `baukit check operability observability` output.
- Every route and job kind produces a span. Errors are logged once, with the request id. New metrics follow
  the naming rules and appear on a dashboard or alert.
- Alerts have a runbook.
- Alert and runbook queries use the series names the exporter really emits, including the suffixes its
  Prometheus exporter adds (`_total`, `_bytes`). A promtool test that feeds the alert's own names proves
  nothing about that; compare with a scrape or the exporter's documented names.

## docs

- `baukit check docs` output in a product: unindexed docs, ADR format, plans without an issue or an end date,
  trackers and status logs, stale baukit versions, long files, home directory paths. It skips a repo without `baukit.toml`, such as baukit itself,
  where `scripts/test_docs_inventory.py` covers the docs. Check by hand that every alert has a runbook.
- The README and guide pages describe what the scope changed. Commands named in docs exist.

## break (diff scope only)

Tries to break the change instead of reading it. Adapted from the `interrogate` and `blast-radius` skills in
pstack (cursor/plugins, MIT). Runs only for `diff <base>`; skip it for `all` and a path. It runs on the second
vendor (see "Second vendor" in SKILL.md).

1. Work in a throwaway worktree at the reviewed sha: `git worktree add <state-dir>/break-wt <sha>`. Never edit
   the reviewed checkout.
2. Blast radius: list every caller, consumer and config of the changed functions, types, routes, schemas and
   flags, across workspaces and templates. A change that looks local but reaches generated products counts
   as reaching them.
3. Name the one fact the change is safe because of: "callers never pass an empty list", "the migration runs
   before the new code reads the column", "this id is always owned by the caller". One sentence.
4. Prove or refute that fact against the real code: a script or test that calls the changed code with the
   input that would break the fact. No mocks of the code under test.
5. Save the repro under `<state-dir>/repro/RV-<n>/` with a one-line run command. That command is the
   finding's evidence command, and it must exit non-zero while the bug exists.
6. If the fact holds, record the repro and its passing output in the Log as checked, not as a finding.

A break finding's Owns includes turning the repro into a regression test in the repo's own suite. Remove
the worktree when the lane ends: `git worktree remove <state-dir>/break-wt`.

## qa (optional)

Run the `qa` skill against the running app and turn its report entries into findings. The evidence command
is the reproduction step.

## accessibility (optional)

Use the `baukit-accessibility` skill's checks on the screens in scope.
