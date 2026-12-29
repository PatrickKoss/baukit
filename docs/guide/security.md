# Secure a product

This page is for product developers who want to know which security checks a generated backend
already runs, what they must add for their own routes and data, and how far baukit's own proofs
go. At the end you know which file holds each check, how to extend it for a new route, and which
claims you cannot lean on.

The paths below are those of a product rendered with
`baukit new <name> --backend --web --auth oidc --mcp`. `<app>` stands for the product name.

## What every product inherits

### Cross-tenant and invalid-token suites

`backend/tests/conformance.rs` has the test `item_routes_deny_other_tenants_and_invalid_tokens`.
It seeds an item as Alice, then runs three `baukit_test` suites over the product's OpenAPI document
against the composed router:

- `assert_cross_tenant_denied` calls every operation as Bob with Alice's ids. Each operation with a
  path parameter must answer 403 or 404, and no body may contain the leak marker. With
  `.owner(token)`, Alice re-reads each resource to prove the denied request changed nothing.
- `assert_auth_negative_suite` sends every `InvalidCredential` to every secured operation and
  expects 401: missing, expired, other audience, unknown key, `alg: none`, wrong issuer, not yet
  valid, HS256 keyed with the public JWK, random `kid`, a duplicate `Authorization` header and a
  `Basic` header. It also sends one valid token per operation, which must not get 401.
- `assert_access_table` calls every route as an anonymous caller and as an agent that lacks the
  permission, and expects 401 and 403 `permission_denied`. The rules are in `access.rs` of the `-api`
  crate, and a route without one is closed.
- `assert_permission_table` compares what each caller gets from each operation with
  `backend/tests/support/permissions.rs`: allowed, 401, 403 or 404. The callers are anonymous and the
  owner, plus an organization member in a platform product.

A new route with a path parameter and no fixture value fails the cross-tenant suite until the
test names a value or an exclusion with a reason. An operation documented without security fails
the auth suite until the case declares it with `.public(method, path, reason)`. A new operation
without a row in `permissions.rs` fails, and so does a row for an operation you removed. The test is marked
`#[ignore = "requires Docker PostgreSQL"]`, so it runs with `cargo test -- --include-ignored`.

The [`baukit-test` README](../../rust/crates/baukit-test/README.md) documents all three suites.

### Settings that turn a check off

`ConfigLoader` refuses to start in every environment but `local`, so also in `testing`, while a product setting whose name starts
with `allow_` is true, such as `suite.allow_loopback`, `suite.allow_dev_scheme` or
`platform_hub.allow_local_http`. Outside local it also refuses a URL of PostgreSQL or Redis on
localhost. `config_loader` in `crates/<product>-bin/src/config.rs` lists the
exceptions with a reason. The template has one, `auth.allow_missing_azp`, in products with a mobile
app. The snapshots in `backend/tests/snapshots/` show every setting per environment, so a default that
turns weaker is a diff in review. See
[the backend guide](backend.md#configuration).

### Composed-router tests

`backend/tests/composed/` runs against the router `compose_api` returns, the one the binary serves:

- `layer_coverage.rs`: every served route is rate limited, body capped and sends the security
  headers. Routes merged outside the OpenAPI document are listed in `support.rs`, and a late
  router missing from that list fails the test.
- `limiter_socket.rs`: the limiter keys on the real socket peer when the app is served the way the
  binary serves it.
- `auth_order.rs`: the IP limiter runs before token verification, so junk bearers cannot buy
  verifier work.
- `operator_routes.rs`: the public API answers 404 on the log level, key rotation and requeue routes.
- `router_proptest.rs`: random requests never succeed on secured paths, never return a 5xx and
  always carry the security headers.

### A fuzz target

`backend/fuzz/fuzz_targets/item_body.rs` feeds bytes to `SaveItemRequest` and asserts that an
accepted item name is non-empty and trimmed. `backend/fuzz` is its own workspace, because
cargo-fuzz needs nightly. The strict profile's `scripts/quality-gate.sh` runs every target for
30 seconds, or for its `<target> <seconds>` line in `backend/fuzz/budgets.txt`.
`BAUKIT_FUZZ_SECONDS` sets every target instead. The standard profile's CI does not run the fuzz targets, so
run them yourself with `cargo +<dated-nightly> fuzz run --fuzz-dir backend/fuzz item_body` using
the nightly pinned in `.github/workflows/ci.yml`.

### `baukit check` rules

CI runs `baukit check ... patterns ... fuzz-lockfile security security-txt --root .`, which reads
`baukit-check.toml`.

- `patterns` runs the ast-grep rules in `lint/ast-grep/rules`. Rules with severity `error` fail
  the check: SQL built with `format!` or spliced strings, a raw HTTP client outside
  `baukit-egress`, `Debug` on secret types, `dangerouslySetInnerHTML`, double casts, lying type
  predicates, response casts and tokens in web storage.
- `security` fails when `axum::serve` runs without `into_make_service_with_connect_info`, when a
  bin crate merges a router without `rate_limited(`, `protect_routes(` or
  `baukit_ratelimit::layers(`, when `opsService.type` in any YAML file is not `ClusterIP`, and
  when a config lists a `null` CORS origin or a plain `http` one outside a file whose path
  contains `local`. It also checks manifests, image builds and the access probes, as the next sections
  describe.
- `proofs` fails when a proof header names a function or a mutant text that is gone, when a Kani
  harness does not call the function it guards, and when a product has more proofs than
  [its caps](#a-proof-for-the-critical-kernels).
- `security-txt` checks every RFC 9116 `security.txt`. It fails when `Contact` or `Expires` is
  missing, when `Expires` has passed, is within 30 days or is more than a year ahead (RFC 9116
  section 2.5.5), and when a product whose `baukit.toml` enables `backend`, `web` or `pwa` has no
  `security.txt` at all.

### Secrets, tokens and database URLs in manifests

`security` reads the product's YAML files, Helm templates and kustomize patches included, and fails on:

- A variable with `valueFrom.secretKeyRef`, an `envFrom` entry with `secretRef`, and
  `secretDelivery: env`. Every child process inherits the environment, and a rotation needs a restart.
  Mount the Secret as a file.
- `subPath` on a volume that holds a Secret. The kubelet never updates such a mount, so the process keeps
  the old secret. Mount the directory. The rule needs the volume and the mount in one YAML document, or
  the chart's volume name `baukit-secrets`.
- A projected `serviceAccountToken` without `audience`, or with `expirationSeconds` above 3600. Without
  an audience the token also opens the API server. A volume that also projects `kube-root-ca.crt` is for
  the API server, so it may leave the audience out.
- A `postgres://` or `postgresql://` URL without `sslmode=verify-full`, in YAML and TOML. `require` and
  `verify-ca` fail too, because they accept a server with another name. Loopback hosts pass, and so do
  compose files, CI workflows, files with `local` in their path, and YAML documents that set the product's
  environment to `local`. The rule cannot read a URL in an encrypted Secret, so check that one yourself.

Directories named `tests`, `test`, `testdata`, `fixtures`, `e2e`, `smoke`, `benches` or `examples` are
skipped. So is a YAML file that does not parse after the Helm actions are removed.

Some programs read a secret only from the environment, such as a proxy that calls `getenv`. List the
manifest in `baukit-check.toml` with the reason:

```toml
[security.env-secrets]
"deploy/media-proxy.yaml" = "The proxy reads its signing key with getenv."
```

The key is the path from the repository root. An entry without a reason fails, and so does one for a file
that no longer passes a secret that way. The other findings have no exception.

### Cargo settings in image builds

Cargo reads `.cargo/config.toml` from the directory it runs in and the directories above it, not from the
directory of `--manifest-path`. `security` follows `WORKDIR`, `COPY` and `cd` through the stages of each
Dockerfile, the generated one included, and fails when the manifest has settings that Cargo does not
read there. Run `cd tool && cargo build` instead of `cargo build --manifest-path tool/Cargo.toml`.

### Access probes are required

For a product with `[capabilities] auth` in `baukit.toml`, `security` reads the OpenAPI document and fails
when:

- a signed-in route has an id in its path, and no Rust code calls `assert_cross_tenant_denied`
- a route needs sign-in, and no Rust code calls `assert_auth_negative_suite`
- the product has a `data-inventory.toml`, and no Rust code calls `assert_subject_erased`, which erases an
  account and then searches every table for it. The [privacy guide](privacy.md) describes it.

The `check_` variants count as well. `assert_permission_table` is optional and replaces none of them.
[ADR 0013](../adr/0013-code-rules-enforced-by-baukit-check.md#which-access-probes-the-check-requires)
compares the three. [The migration page](../migrations/security-check-rules.md) shows how to add the
probes to an existing product.

### Tables without an owner

`rust-sql-unscoped-by-id` fails `baukit check patterns` when a function takes an id, takes no owner and
runs a `SELECT` or `DELETE` with `WHERE id = $1` as its only filter. Take the owner and write
`WHERE owner_id = $1 AND id = $2`.

Some tables have no owner, such as a catalog that every account reads.
List them in `baukit-check.toml` with the reason:

```toml
[patterns.global-tables]
countries = "Reference data that every account reads."
```

The reason says why no caller can reach the row of another owner. The check fails on an entry without a
reason and on an entry that no query needs. The entry exempts every query on the table, so do not list a
table with an owner column because one query is safe. Put `// ast-grep-ignore: rust-sql-unscoped-by-id --
<reason>` on that query instead.

A queue that only the worker reads has an owner column when an erasure has to find its rows. A job that gets
only the id looks up the owner first, with `SELECT owner_id FROM revocation_queue WHERE id = $1`, and filters
every later query by both. The rule accepts that lookup.

The rule does not see an `UPDATE`, a `FOR UPDATE` lock, SQL in a constant or a function that takes the
owner and leaves it out of the query. The cross-tenant suite covers those.

### The email claim

Some identity providers accept a sign-up with an address the person does not own. The token then carries
`email` with `email_verified` false. `rust-email-claim-unverified` fails when a function reads the `email`
claim and never reads `email_verified`. Select both with `ClaimMapping::profile_claims` and keep the address only when
the second one is true:

```rust
fn verified_email(principal: &Principal) -> Option<&str> {
    let verified = principal.profile_claim("email_verified").and_then(ProfileClaim::as_bool);
    principal.profile_claim("email").filter(|_| verified == Some(true))?.as_str()
}
```

The rule knows the claims of a `Principal`. It does not see a product that decodes a token or a userinfo
response itself.

### Vulnerability disclosure

`baukit new` writes `SECURITY.md` (reporting channel, response targets, supported versions) and
`docs/incident-response.md`, which puts the CRA Article 14, GDPR Article 33 and 34 and BSIG
section 32 deadlines side by side with a report template for each. It also writes one
`security.txt` per public origin:

| Flavor | File | Served at |
|---|---|---|
| web | `web/public/.well-known/security.txt` | the Vite build copies it into `dist/`, nginx serves it |
| mobile with PWA and no web app | `mobile/public/.well-known/security.txt` | the Expo web export copies it into `dist/` |
| backend | `backend/crates/<app>-bin/src/security.txt` | `GET /.well-known/security.txt`, compiled into the API and merged inside the rate limiter |

`Contact` is `security@` at the `[gitops] domain`; change it before go-live if that mailbox does
not exist. RFC 9116 section 2.5.2 wants `Canonical` to list every URI a copy is served from. The
API copy lists `https://<app>-testing.<domain>/.well-known/security.txt` and
`https://<app>.<domain>/.well-known/security.txt`, the two hosts `deploy/gitops` routes to the API,
and `security-txt` fails when the API copy misses either one. The web and PWA copies have no
`Canonical`, because no generated file names their host; add one line per host when you deploy
them. There is no `Policy` line until you publish `SECURITY.md` on a page; then add
`Policy: <its URL>` to every copy. The check treats `Policy` as optional.
`Expires` is 364 days after the day `baukit new` ran. The files are product-owned, so
`template-files` does not hash them and a template upgrade never rewrites them. To renew, run
`baukit check security-txt --update`, which sets `Expires` 364 days from today in every
`security.txt` in the repository, and redeploy. That is by design: the backend copy and the web
or PWA copy expire together, so one run renews both. Do it when the check starts failing 30 days ahead,
or as part of each baukit upgrade.

### Supply chain and workflows

`scripts/repo-lint.sh` has one step per tool, and both profiles run them:

- `workflow-lint`: actionlint and zizmor over `.github/workflows`, configured by `zizmor.yml`.
- `secret-scan`: gitleaks over the history of the checked-out commit, configured by `.gitleaks.toml`.
- `osv`: osv-scanner over the lockfiles, configured by `osv-scanner.toml`.
- `deny`: cargo-deny with `backend/deny.toml`.

### The ops port stays inside the cluster

The ops listener serves metrics and admin endpoints on its own port, see
[ADR 0011](../adr/0011-separate-api-and-ops-listeners.md). The chart schema in
`deploy/chart/baukit-app/values.schema.json` accepts only `ClusterIP` for `opsService.type` and
`workerOpsService.type`. The `security` rule checks the product's `deploy/values.yaml` too.

## What the product must add

### A route and its second-principal test

Repository queries on tenant data take the owner and the id together:
`WHERE owner_id = $1 AND id = $2`. When you add a route that takes an id, add its path parameter
to the `OperationFixtures` in `conformance.rs` with a value the first principal owns, and a body
with `.body(method, path, json)` for writes. The permission table sends the same values. Add the
operation's row to `tests/support/permissions.rs` with what each caller gets, above the rows that
delete the item or the account. A caller counts as allowed only when the route answers 2xx, so the
body has to be valid. A product with personal tokens adds a caller to `CALLERS`, and the compiler then
asks for its outcome in every row. If the route acts only on the caller, exclude it
with a reason, as the template does for `DELETE /me`. Organization routes need a second run with
two organizations.

### A fuzz target with an oracle

Add a target under `backend/fuzz/fuzz_targets/` and a `[[bin]]` entry in `backend/fuzz/Cargo.toml`
for every parser of untrusted bytes: imports, custom headers, envelopes. The target asserts an
invariant on accepted input, as `item_body.rs` does. A target that only checks for panics finds
less. Seed `backend/fuzz/corpus/<target>/` from fixtures, never from production data.

### A property test

Use `proptest` for Rust logic with an inverse, a merge or an owner key, and fast-check in a
`*.property.test.ts` file for TypeScript clients. `router_proptest.rs` is the template's example.
The `baukit-security-testing` skill has patterns for round trips, idempotent batches and signature
tampering.

### A proof for the critical kernels

Prove the few functions where a bug is silent and expensive, such as quota arithmetic. The
`baukit-critical-proofs` skill has the selection procedure and the tool table. Put the decision into
a pure function that the production code calls, and prove it in the same file. This example is
`backend/crates/notes-domain/src/quota.rs`:

```rust
pub fn quota_after(used: u64, limit: u64, cost: u64) -> Option<u64> {
    let free = limit.checked_sub(used)?;
    (cost <= free).then(|| used + cost)
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn amount() -> impl Strategy<Value = u64> {
        prop_oneof![0_u64..16, u64::MAX - 4..=u64::MAX, any::<u64>()]
    }

    proptest! {
        /// P-01: the admitted costs of any request sequence add up to at most the limit.
        /// Guards: notes_domain::quota::quota_after
        /// Mutant: crates/notes-domain/src/quota.rs: `limit.checked_sub(used)?` -> `limit`
        #[test]
        fn admitted_costs_stay_within_the_limit(
            limit in amount(),
            costs in prop::collection::vec(amount(), 0..16),
        ) {
            let mut used = 0;
            let mut admitted = 0_u128;
            for cost in costs {
                if let Some(after) = quota_after(used, limit, cost) {
                    used = after;
                    admitted += u128::from(cost);
                }
            }
            prop_assert!(admitted <= u128::from(limit));
        }
    }
}

#[cfg(kani)]
mod proofs {
    use super::*;

    /// K-02: usage never passes the limit, and every cost that fits is admitted.
    /// Bounds: none, loop-free code over every `u64`.
    /// Guards: notes_domain::quota::quota_after
    /// Mutant: crates/notes-domain/src/quota.rs: `cost <= free` -> `cost < free`
    #[kani::proof]
    fn quota_admits_exactly_what_fits() {
        let (used, limit, cost): (u64, u64, u64) = kani::any();
        let after = quota_after(used, limit, cost);
        kani::cover!(after.is_some());
        kani::cover!(after.is_none());
        let wanted = u128::from(used) + u128::from(cost);
        assert!(after.map(u128::from) == (wanted <= u128::from(limit)).then_some(wanted));
    }
}
```

Kani proves the single step for every `u64`. The property test samples whole request sequences.
Each `Mutant:` line names a change that makes its proof fail, and the paths are relative to
`backend/`. [Proof headers](../verification.md#proof-headers) has the grammar.

```sh
cargo test --manifest-path backend/Cargo.toml -p notes-domain
sh scripts/quality-gate.sh --step kani
baukit check proofs --root .
```

The strict profile's gate has the `kani` step once a crate has `cfg(kani)` code. It installs the pinned
Kani into `.tools/` on first use and gives each harness 60 seconds. `.github/workflows/nightly.yml`
runs longer Kani and fuzz budgets and every declared mutant. A red scheduled run opens an issue with the
failed jobs, and the next green run closes it. A strict backend starts with one example,
K-01 on `pull_limit` in the domain crate. A product without the strict profile runs `cargo kani` in its
own CI, and `baukit check proofs` fails when it has harnesses and no such line.

A product has at most 8 Kani harnesses, 2 Verus twins, 6 fuzz targets and 2 TLA+ models, and no
setting raises that.

### A threat model

The `baukit-threat-model` agent skill writes `docs/threat-model.md` for the product: data classes,
trust boundaries and one row per control. The `baukit-security-testing` skill then adds a test per
row and names the row ID in the test. Baukit's own [threat model](../threat-model.md) shows the
row format. See the [agent skills guide](agent-skills.md) to install them.

### Pull SQL conformance

Pull SQL for sync tables is product code. `baukit_test::check_pull_conformance` drives writes
that stamp several rows with one revision across two tables, overwrites rows while a pull pages,
pages one row per table at a time and compares the client replica with the source:

```rust
pub async fn check_pull_conformance<A: PullConformanceAdapter>(
    adapter: &A,
) -> Result<(), PullConformanceError>
```

Source: `rust/crates/baukit-test/src/pull_conformance.rs`. The adapter implements
`create_owner`, `write(owner, table, rows)` and `pull(owner, after, limit)` against the product's
real tables. `assert_pull_conformance` panics with the violation instead. See
[data and sync](data-and-sync.md) for the pull window.

### Fenced writes after erasure

Every product write for an authenticated subject runs inside a transaction that holds the subject
lock and passed the erasure fence. `PostgresErasureStore::guard_subject` does both:

```rust
pub async fn guard_subject(
    &self,
    transaction: &mut Transaction<'_, Postgres>,
    subject: &str,
    authenticated_at: Option<Timestamp>,
) -> Result<(), ErasureError>
```

Source: `rust/crates/baukit-erasure/src/postgres/mod.rs`. It returns `ErasureError::ProfileErased` for a
session the fence rejects. `begin_guarded_write(subject, authenticated_at)` opens the transaction
and calls it for you. The template's `backend/crates/<app>-postgres/src/lib.rs` calls
`guard_subject` before it resolves the user. See [privacy](privacy.md).

## What baukit proves, and where each proof stops

[ADR 0027](../adr/0027-verification-strategy.md) assigns one tool per property class, and each
tool runs as a `scripts/ci-gate.sh` step. [Verification targets](../verification.md) lists every
harness, twin and model with its bounds. A proof covers only what its harness or model states.

### Fuzz targets

`rust/fuzz/fuzz_targets` holds targets for the decoders of untrusted input: `egress_destination`,
`event_envelope`, `expo_responses`, `http_headers`, `identity_deletion_payload`, `idp_delete_url`,
`jwks_parse`, `jwt_verify`, `mcp_jsonrpc`, `media_grant_verify`, `oauth_state_parse`,
`receipt_verify`, `return_page`, `session_cookie`, `suite_event_decode`, `suite_return_url`,
`suite_ticket`, `sync_hlc`, `webhook_verify` and `xff_resolve`. The `fuzz` step runs each for its seconds in `rust/fuzz/budgets.txt`, else 30, and a
nightly run uses 1800 seconds. A clean run means no crash was found in that time. It does not
mean none exists.

### TLA+ models

`models/` holds protocol models that TLC checks over every interleaving of a small instance. Each
`_current` config reproduces a bug in the code before its fix, or a rejected design, and must still
report it:

| Model | What the `_current` configs reproduce |
|---|---|
| SyncPull | a page cut inside one revision loses rows (F-06), and a cursor taken across tables under READ COMMITTED skips a row (F-07) |
| JobLease | a stalled attempt whose lease expired still writes the job result |
| BffSessionFamily | a refresh rolled back after the IdP rotated the token logs out an honest browser, and a second sign-in leaves the first family alive |
| ErasureSaga | an erasure completes while product rows survive (F-40), and a lock-free admission lets a fenced session write (F-42) |
| ClientAccountSwitch | an erase signal deletes another account's partition (F-38), a push carries another subject's token (F-53), a push leaves after erasure (F-54), a late call leaves the store, push or analytics on the previous account, and a deletion or a sign-out reaches the next account |
| MembershipCache | a Billing member passes a Member check, a removed member stays cached after the removal event, and a late summary brings back the grant of a suspended organization |
| KeyRotation | designs that were rejected before the code was written: without the foreign key a row loses its data key, and without a database read on a cache miss an instance cannot open a new row |
| SendOnce | a worker sends a notification without holding the delivery claim |
| ClientSync | an answer settles a newer edit of the same row, a page or a late refusal replaces an edit, and a pulled row that the device skips while an edit is pending never shows up. A row that the app refuses stops the pull for good, gets lost, replaces a newer edit or comes back after the server deleted it |
| EntitlementReconcile | an event deletes the cached entitlement, so the row falls behind the event. Free answers raise the revision, so a purchase is refused, or a late paid answer replaces a newer free one. A read that ends after an erasure stores the row again |
| CreditSpend | a retry under a shared key gets a released hold back, and a worker runs the job although the settle failed. For a product that runs first and settles afterwards: a second delivery runs the job again although the settle is open |
| JwksFlight | a client that hangs up during the first key fetch blocks sign-in for a cooldown, and a new key is called unknown while its fetch runs. Two rejected fixes: a fetch in its own task alone, and a cooldown stamped at the end alone. Two more: a replaced fetch that still stores its older set, and a fetch lost with its runtime that starts a cooldown |
| ProviderGrant | two renewals ask with the same refresh token, a renewal brings a removed connection back or replaces newer tokens, and a refused refresh token is sent again and again |
| SuiteLink, SuiteInbox | no `_current` config, only the fixed design |

Each model checks small constants, such as three tabs or two replicas. A model is an abstraction,
and it can drift from the code it describes. The trace tests compare the two: each records a run of
the code, and `models/trace-check.sh` asks TLC whether the model allows it. The `residual/` configs,
which CI does not run, show what remains or why a simpler fix fails.
`BffSessionFamily/residual/LostResponse.cfg` logs out a browser that comes back more than 5 minutes
after its cookie was replaced, when every refresh response since got lost.
`MembershipCache/residual/NaiveEviction.cfg` shows an eviction that a running hub read undoes.
See [`models/README.md`](../../models/README.md).

### Kani harnesses

Kani proves pure kernels for every input within the bounds each harness states in its `Bounds:`
line. `make proofs-list` prints the table, and the `kani` step fails on a harness without bounds.
Outside those bounds nothing is proven.

### Verus

V-01 to V-03 prove the HLC step, the token bucket and the pull page merge for traces of any length.
Verus runs on twins in `rust/verus`, not on the production code. Proptests and Kani harnesses in
`rust/verus/equivalence` tie each twin to production, and a twin can still drift in ways they miss.

### Cross-language vectors

`fixtures/**/generated-v1.json` come from the generators in `scripts/vector-generators.toml`. The
`vectors` step fails when the committed files differ from the generator output. Vectors show that
implementations agree on the listed cases only.

### Known gaps

These come from the known gaps in [verification targets](../verification.md#known-gaps):

- K-12 runs at reduced width: `now` is an `i16` and `duration` a `u8 + 1`. A proptest samples the
  full `i64` range instead.
- The pull page merge has no Kani equivalence harness, because CBMC runs out of memory on the
  `Uuid` compare and sort. Its twin link is a 4096-case proptest. Verus proves V-03 itself.
- K-18 proves the OAuth state length gate only. The `oauth_state_parse` fuzz target covers the
  decoder.
- K-21 proves per byte, over every 3-byte string and every single `char`. Proptests cover longer
  segments.
- The previous release's tests run against the new schema, but nothing checks how old code reads rows
  that a new migration rewrote.
- Suite receivers still accept live deliveries signed only with v1.
- Nothing checks that a new kernel, protocol or decoder gets the tool its class calls for. Review
  catches that, or nobody does.

## Reference

- [Baukit threat model](../threat-model.md)
- [Verification targets](../verification.md)
- [`models/README.md`](../../models/README.md)
- [`baukit-test` README](../../rust/crates/baukit-test/README.md)
- [`baukit-erasure` README](../../rust/crates/baukit-erasure/README.md)
- [`lint/README.md`](../../lint/README.md)
- [ADR 0011: separate API and ops listeners](../adr/0011-separate-api-and-ops-listeners.md)
- [ADR 0013: code rules enforced by baukit check](../adr/0013-code-rules-enforced-by-baukit-check.md)
- [ADR 0015: request admission](../adr/0015-request-admission.md)
- [ADR 0016: outbound HTTP through egress](../adr/0016-outbound-http-through-egress.md)
- [ADR 0017: identity providers and bearer verification](../adr/0017-identity-providers-and-bearer-verification.md)
- [Managed data keys](../migrations/managed-data-keys.md)
- [ADR 0018: credential vault records](../adr/0018-credential-vault-records.md)
- [ADR 0027: verification strategy](../adr/0027-verification-strategy.md)
- [Migration: security suites and composed API](../migrations/security-suites-and-composed-api.md)
- `templates/backend/backend/tests/conformance.rs`
- `templates/backend/backend/tests/composed/`
- `templates/backend/backend/fuzz/`
- `templates/common/scripts/repo-lint.sh`
- `agent-skills/skills/baukit-threat-model/SKILL.md`
- `agent-skills/skills/baukit-security-testing/SKILL.md`
