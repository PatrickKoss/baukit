# Snapshots and contracts

A snapshot test stores the output of a run and fails when the output changes. A contract test
checks output against a document that someone wrote on purpose, such as the OpenAPI schema. Both
catch changes nobody meant to make. A snapshot is cheap to write and easy to bless blindly, so this
page says when to use which and how to update one without losing what it tested.

## Pick the check

| Output | Check |
|---|---|
| CLI text, rendered config, generated files | snapshot (insta in Rust, Vitest or Jest `toMatchSnapshot` on plain data) |
| HTTP request and response bodies | contract: `assert_response_matches_openapi` and `assert_request_matches_openapi` from `baukit-test` |
| The OpenAPI document against the code | the generated `openapi_drift` test |
| The OpenAPI document against the last release | a breaking-change diff with oasdiff |
| A rendered React or React Native component | assertions on what a user sees (role, name, text), never a snapshot of the tree |
| A decision with many inputs | a fixture corpus or a property test, not a snapshot of one run |

## Keep snapshots readable

`baukit check snapshots` enforces the rules a reviewer needs to read a snapshot diff:

- A snapshot has at most 200 lines. Split it, or snapshot the part the test is about.
- It holds no live timestamp or UUID. Redact them (insta's `redactions`, a fixed clock, a seeded id
  generator) so a rerun prints the same bytes.
- It never pins a component tree rendered by Testing Library or `react-test-renderer`.
- Every Jest test script runs with `--ci`, so a missing snapshot fails instead of being written.

In Rust, run insta with `INSTA_UPDATE=no` in CI and `cargo insta test --unreferenced=reject`, which
fails on a snapshot file no test reads.

## Bless a changed snapshot

Accepting new output (blessing) makes it the expected result. Read every diff first:

1. Run the suite without updating and let it fail.
2. Review each changed snapshot as a diff: `cargo insta review`, or `git diff -- '*.snap'` after a
   Vitest or Jest run of the one file with `-u`.
3. Name the code change that explains each hunk. A hunk nothing explains is a bug or an unstable
   value; fix it before you accept anything.
4. Accept per file, not per workspace, and commit the snapshots with the code that changed them.

Baukit's own CLI tests pin a SHA-256 per generated file in `cli/tests/snapshots/*.tree`. After a
template change, re-bless them and read the changed paths:

```sh
cargo run --manifest-path cli/Cargo.toml --example bless_snapshots
git diff --stat cli/tests/snapshots/
```

Every changed path must be a file you meant to touch.

## Check responses against the OpenAPI document

The `openapi_drift` test proves that `backend/openapi.json` matches the utoipa annotations. It does
not prove a handler returns what the annotation says. In the route's integration test, check the
real response:

```rust
baukit_test::assert_response_matches_openapi(
    &document,
    &baukit_test::ObservedResponse {
        method: "GET",
        path: "/widgets/{id}",
        status: 200,
        content_type: Some("application/json"),
        body: &body,
    },
);
```

`path` is the documented template. The assertion fails with the operation, the status and the JSON
pointer of the first mismatch. `assert_request_matches_openapi` does the same for a request body the
test sends. Cover one success and each documented error status.

## Catch breaking changes

Diff the document against the base branch before you merge:

```sh
git show origin/main:backend/openapi.json > /tmp/openapi-base.json
oasdiff breaking /tmp/openapi-base.json backend/openapi.json --fail-on ERR
```

Use the oasdiff version `deploy/tools.toml` pins. Removing a path or a response field, adding a
required request field, narrowing an enum and changing a type all break a client that already
ships. Baukit runs the same diff over its template documents and the platform API with
`scripts/openapi-breaking.sh` and writes the result into the release's upgrade notes.

Wire vectors under `fixtures/` get the same treatment in baukit's release tier and nightly CI run.
`scripts/release-diff.sh` checks out the newest `v*` tag below `HEAD` as a worktree under
`.release-diff/`, swaps the two sides' `fixtures/` directories, and runs each side's vector tests in
Rust and TypeScript. The previous release decodes the current vectors, and the current code decodes
the previous ones. Only families whose vectors changed run; `--every-format` runs them all. A
failing format fails the run unless a CHANGELOG of a crate or package whose tests read it gained a
line that starts with `Breaking:` and names the format, such as `Breaking: the event envelope
renames sourceApp`. The script also renders the combined fixture product with both CLIs and lists
the added, removed and changed files in `.release-diff/report.md`. That list never fails the run;
it goes into the release PR body.

The [add-endpoint skill](../../agent-skills/skills/baukit-add-endpoint/SKILL.md) walks through both
checks for a new route, and the [quality-gates skill](../../agent-skills/skills/baukit-quality-gates/SKILL.md)
has the blessing steps.
