# OpenAPI drift

`backend/openapi.json` is the contract. The Rust code is the only thing allowed
to author it, and every client reads it. {% if context.quality_strict %}The gate steps `rust-tests` and
`openapi` enforce one half each.
{% else %}The `api-drift` job in
`.github/workflows/ci.yml` enforces both halves.
{% endif %}
## Why a committed file at all

The specification could be generated on demand, but then no reviewer ever sees
an API change. Committing it puts every added field, renamed property, and
removed endpoint into the diff, next to the code that caused it. The check's job
is to make sure that file cannot lie.

## What {% if context.quality_strict %}the gate{% else %}the job{% endif %} checks

{% if context.quality_strict %}1. **The specification matches the code.** The step `rust-tests` runs
   `backend/tests/openapi_drift.rs`, which fails when `backend/openapi.json`
   differs from the document that the code builds. The step `openapi` does not
   compile the backend, so it passes on an old file.
2. **Every consumer matches the specification.** The step `openapi` reruns
   `scripts/openapi-client.sh` and fails if any generated declaration changed
   or is not committed.

After a change of a route, run `make openapi` before the gate.
{% else %}1. **The specification matches the code.** It copies the committed file aside,
   runs `scripts/openapi.sh` to regenerate it in place, and `diff -u`s the two.
   The diff is deliberate: a failure prints the actual delta, so the fix is
   obvious without a local reproduction.
2. **Every consumer matches the specification.** It reruns
   `scripts/openapi-client.sh` and fails if any generated declaration changed.
   A consumer that has never been generated is reported and skipped, since it
   has nothing to drift from yet.

`backend/tests/openapi_drift.rs` runs the first check as a plain `cargo test`,
so the same failure appears locally before a push.
{% endif %}
The same file also checks names. Every JSON property and every path and query
parameter must be camelCase, such as `createdAt` or `nextCursor`. Give each
request and response DTO `#[serde(rename_all = "camelCase")]`. A failure lists
each offending name with its JSON pointer into the document. Enum values, error
codes, and header names are values or HTTP names and stay as they are. When a
standard fixes a name, such as the OAuth 2.0 `access_token`, add it to
`STANDARD_DEFINED_NAMES` in the test instead of renaming it.

{% if context.auth_enabled %}`scripts/openapi.sh` also writes `backend/permissions.json`, the list of all
permissions with their default. `backend/tests/composed/access.rs` fails when it
differs from the code. The rules in `backend/crates/{{ context.app_name }}-api/src/access.rs` set
`x-access` and the scopes of each operation.

{% endif %}The test fails as well when a route documents a path parameter that its path
does not contain. The usual cause is a query struct behind `ApiQuery` without
`#[into_params(parameter_in = Query)]`, which utoipa documents as path
parameters.

## Multiple consumers

One specification usually feeds several clients: a web app, a mobile app, an MCP
server, a partner SDK. They drift independently, and the one nobody regenerated
is the one that breaks in production.

Add each consumer to `openapi.consumers` in `baukit.toml`. The script reads that
list, and {% if context.quality_strict %}the step `openapi`{% else %}the workflow{% endif %} checks each committed output. A local
`sh scripts/openapi-client.sh` and CI therefore cover the same files.

```toml
[openapi]
schema = "backend/openapi.json"
consumers = ["generated/openapi.d.ts", "web/src/api/schema.d.ts"]
```

Commit every generated file the script writes. An untracked one passes a `git
diff` check without ever being compared.

## When {% if context.quality_strict %}a step{% else %}the job{% endif %} fails

Regenerate and commit. Do not hand-edit `backend/openapi.json`, and do not
regenerate only the consumer that broke. If the change was not intended, the
failure is telling you the code changed the public API by accident, which is the
whole reason the gate exists.
