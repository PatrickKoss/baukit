# New `baukit check security` rules

`baukit check security` reads manifests and Dockerfiles and looks for the access probes. Run it after you
bump the CLI:

```bash
baukit check security --root .
```

## Add the access probes

A product with `[capabilities] auth` needs a test that calls both suites of `baukit-test`:

| Finding | Suite | Required when |
|---|---|---|
| no test calls `assert_cross_tenant_denied` | calls each route with an id as a second user | a signed-in route has an id in its path |
| no test calls `assert_auth_negative_suite` | sends invalid tokens to each signed-in route | a route needs sign-in |

Hand-written tests for single routes do not satisfy the rule, because a new route has no such test. The
suites read the OpenAPI document, so they fail for a route that nobody thought of. Delete a hand-written
test only if it asserts nothing else.

`assert_permission_table` is a third suite and stays optional. It compares the status of each caller with
a reviewed table. It sends no forged token and does not look for leaked or changed data, so it replaces
neither of the other two. [ADR 0013](../adr/0013-code-rules-enforced-by-baukit-check.md#which-access-probes-the-check-requires)
has the reasons.

Start from `item_routes_deny_other_tenants_and_invalid_tokens` in the template's
`backend/tests/conformance.rs`:

1. Build the router that the API binary serves, with `MockOidcServer` as the issuer. In-memory
   repositories work, but a route whose store is missing answers 500 and fails the probe.
2. Create one resource as the first user, with a text that appears nowhere else. Pass that text to
   `leak_marker`, the first user's token to `owner` and the second user's token to `CrossTenantCase::new`.
3. Describe the requests in `OperationFixtures`. Set a value for each path parameter and a valid body for
   each route that parses its body before it checks the owner. Leave out an `Authorization` header,
   because the suites add their own and two headers give 401 everywhere.
4. A path parameter has one value per call. If `{id}` names a run on one route and a list on another, call
   `assert_cross_tenant_denied` once per resource and exclude the other resource's routes.
5. Run the test and read each line. Declare a route without sign-in with
   `.public(method, path, reason)`. Use `.exclude(method, path, reason)` for a route that takes no id of a
   user, such as a catalog, and name the test that covers it.

The suites also find errors in the document. A route that answers 404 without a token, although the
document says it needs one, either checks sign-in too late or allows guests. Fix the order, or document
the sign-in as optional.

## Fix the manifests and Dockerfiles

- **Secret in the environment.** Mount the Secret as a file. If the program can only read its
  environment, add the manifest to `[security.env-secrets]` in `baukit-check.toml` with the reason. The
  same entry accepts `config.secretDelivery: env` in a values file.
- **`subPath` on a Secret volume.** Mount the directory and point the program at the file in it.
- **Projected ServiceAccount token.** Set `audience` to the service that checks the token and
  `expirationSeconds` to 3600 or less. Copied `kube-api-access` volumes often have 3607. The API server
  recognizes that number and can issue a token that stays valid for a year.
- **Database URL.** Set `sslmode=verify-full` and `sslrootcert`.
- **Cargo settings.** Change into the manifest's directory before you run `cargo`.

[Secure a product](../guide/security.md#secrets-tokens-and-database-urls-in-manifests) lists what the
rules read and skip.
