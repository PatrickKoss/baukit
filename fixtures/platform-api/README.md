# Platform API responses

`v1/openapi.json` is the `/platform/v1` part of the OpenAPI document the hub
repository `schluesselbund` exports as `backend/openapi.json`: its paths and the
schemas they reference. The `fixtures/platform-api/v1/openapi.json` entry in
`scripts/vector-generators.toml` pins the exported file by commit and SHA-256,
and `info.x-source` in the cut records the same pin.

`generate.py` runs in the `vectors` step. It checks the pin and validates every
recorded body in `v1/responses.json` that names a `method` and `path` against
the schema of that route and status. The `openapi-breaking` step diffs the cut
against the last release tag with oasdiff, so the upgrade notes list what a pin
change breaks. To move the pin, export the hub's document at the new
commit, set `commit` and `sha256` in the registry, then run
`python3 fixtures/platform-api/generate.py --source PATH/TO/openapi.json`.

`v1/responses.json` records `/platform/v1` credit and organization response
bodies from the hub at the commit in `hubCommit`. Each entry names its source:
the route DTO, the error mapping and the hub route test that asserts it. The
Rust and TypeScript contract tests serve these bodies from a local mock server
or parse them directly. Entries without a `path` are not hub routes (the token
response comes from Keycloak) or record an older hub on purpose
(`organizationSummaryWithoutName`), so the spec does not check them.

`requests` records request bodies Baukit sends. `requests.entitlementTicket`
follows Schlüsselbund C27 (commit 823f394, merged as aa3204d), which adds
`includeBilling` to `POST /platform/v1/entitlements/tickets`. The claims the hub
issues for it are recorded in the hub's `fixtures/platform-tickets/v1/billing.json`.
