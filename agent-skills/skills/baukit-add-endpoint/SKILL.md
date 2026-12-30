---
name: baukit-add-endpoint
description: Add or change an HTTP API endpoint in a Baukit-generated Rust backend while preserving its boundaries, error envelope, Utoipa schema, OpenAPI drift test, and generated TypeScript declarations. Use when working on new routes, request or response DTOs, service operations, or endpoint contract changes.
---

# Add a backend endpoint

Work from a generated product root whose `baukit.toml` enables `backend`. Extend the existing vertical slice; do not copy template code into the product or hand-edit generated OpenAPI artifacts.

## Preserve the generated boundaries

Use the product name from `baukit.toml` in these paths:

- `backend/crates/<product>-domain/src/lib.rs`: business types and invariants.
- `backend/crates/<product>-ports/src/lib.rs`: repository or integration traits and boundary errors.
- `backend/crates/<product>-services/src/lib.rs`: use cases depending only on domain and ports.
- `backend/crates/<product>-postgres/src/lib.rs`: SQLx adapter; add a migration under `backend/migrations/` when persistence changes.
- `backend/crates/<product>-api/src/lib.rs`: Axum routes, request/response DTOs, service-error mapping, and Utoipa declarations.
- `backend/crates/<product>-bin/src/`: adapter composition and process binaries.

Keep dependency direction domain → ports → services → adapters/API → bin. Add focused tests at the layer where behavior belongs.
For a table pulled by offline clients, follow "Shape each syncable table" in `<baukit>/docs/guide/data-and-sync.md` before writing its migration or repository methods.

## Keep the HTTP contract

1. Register the route and use Baukit extractors such as `ApiJson` and `ApiPath` so rejection responses use the standard envelope.
2. Return `ApiError`; never serialize an ad hoc error body. Public codes must be stable snake_case, messages must be safe, validation details must be structured, and internal causes must stay out of responses. The envelope serializes as `{ "error": { "code", "message", "requestId", "details" } }`.
3. Document every success and error response with `#[utoipa::path]`. Use `ErrorEnvelope` for error bodies.
   Give every request and response DTO `#[serde(rename_all = "camelCase")]` and name path and query
   parameters in camelCase. The generated `openapi_drift` test fails on any other property or
   parameter name and prints its JSON pointer.
4. Add the handler to `ApiDoc`'s `paths(...)`; add new DTOs and error schemas to `components(schemas(...))`.
5. Follow `<baukit>/docs/adr/0012-http-wire-contract.md`, `<baukit>/docs/platform/telemetry-spec.md` and `<baukit>/docs/platform/resource-budgets-contract.md`. Do not add endpoint-specific HTTP metrics; `baukit-http` records the standard RED metrics once.

Use the field helpers that `baukit-http` exports:

```rust
return Err(ApiError::validation_field(
    "name",
    "must contain at most 120 characters",
));

return Err(ApiError::validation_fields([
    ("startsAt", "must be before endsAt"),
    ("endsAt", "must be after startsAt"),
]));
```

Use `ApiError::new(...).with_details(...)` when the endpoint needs a stable product code other than `validation_failed`. Keep detail keys stable, name fields by their camelCase wire name, and keep values safe for clients.

## Prove who may call it

A product with sign-in tests access for the whole API document, so a new operation fails the suite until you
describe it:

1. Put the owner into the query: `WHERE owner_id = $1 AND id = $2`. Another owner's id and an unknown id both
   answer 404, so a caller cannot tell them apart.
2. Add a `.route(method, path, access)` row to `backend/tests/support/permissions.rs`: `SIGNED_IN` for a
   collection of the caller, `OWNER_ONLY` for one record. The rows run from top to bottom, so a row that
   deletes something goes to the end.
3. `assert_cross_tenant_denied` and `assert_auth_negative_suite` in `backend/tests/conformance.rs` probe every
   operation of the document. Give them what the route needs: `.path_value(...)` for a new path parameter and
   `.body(...)` for a new request body. Use `.exclude(...)` only for a parameter that is not an owned id, and
   name the test that covers the route instead.
4. Give the route a rule in `ROUTES` of `backend/crates/<product>-api/src/access.rs`: `Granted` with a
   permission named `<resource>:<action>`, `SessionOnly` for what an agent must never do, such as account and
   consent changes, or `Public` when the handler checks its caller itself. Without a rule the API does not start,
   or answers 403 for a route outside the OpenAPI document. Review the change of `backend/permissions.json`.
5. Merge the route inside the rate limiter. `baukit check security` fails on a `.merge(...)` past it.

## Prove ingress parity and replay behavior

Before implementing, write down and test:

1. Length, numeric, chronology, enum, uniqueness, and cross-field bounds.
2. The same invariant at every applicable write ingress: REST, MCP/agent tools, sync ingestion, local persistence, imports, and background jobs. Put the rule in product domain/service code so adapters cannot diverge.
3. A stable snake_case error code and structured details for each client-actionable outcome.
4. One transaction for every compound action, including derived records and outbox rows.
5. Same-tick duplicate activation, client retry, transport timeout, process restart, and replay behavior.
6. An idempotency key representing the user's intent whenever one action may create multiple records. Follow `docs/platform/replay-safe-mutations.md`: parse with `baukit_http::IdempotencyKeyRule`, store the key digest, a canonical fingerprint, and the response snapshot in the same transaction as the result, give records an expiry with bounded cleanup and erasure, and prove it with `baukit_test::check_replay_safe_mutation_conformance`.

Add tests at each ingress plus transaction rollback and idempotent replay tests. A UI disabled state is not a same-tick mutex and an HTTP timeout is not proof that a write failed.

For generated TypeScript clients, branch on the typed Baukit error and localize from `code + details`:

```ts
import { isApiError } from "@baukit/api-runtime";

try {
  await createWidget(input);
} catch (error) {
  if (isApiError(error, "validation_failed")) {
    showFieldErrors(error.details);
  } else if (isApiError(error)) {
    showError(resolveApiError(error.code, error.details) ?? error.message);
  } else {
    throw error;
  }
}
```

`message` is safe fallback text, not a stable localization key. Keep resolution and user-facing copy product-owned.

## Set resource budgets

Before implementing a write endpoint, record an explicit limit or an explicit decision that no limit
applies for each of these:

- request body bytes;
- collection length;
- compact serialized document bytes;
- live rows per owner and, where applicable, per parent;
- bulk batch size; and
- expensive work per named time window.

Enforce body and batch limits before parsing, persistence, outbound calls, or other expensive work.
Count text as Unicode scalar values after trimming. Measure documents by the UTF-8 bytes in their
compact JSON encoding. Row caps count live rows. Updates must succeed at capacity, and soft-deleted
rows must release capacity.

When only accepted changes should consume a time-window budget, reserve the submitted batch with
`AmountBudget::consume` before processing. Call `AmountBudget::release` with the rejected amount
afterward. A release applies to the current subject window and floors usage at zero.

Give every rejected budget a stable snake_case reason code with safe structured details. Apply the
same rule and code to REST, sync ingestion, imports, and local writes. Include equivalent background
writes when they accept the same data. Keep the limits, reason codes, persistence, and policy in the
product.

State each bound once, in `limits.json` at the product root. `limits.rs` in the domain crate reads it and holds
`check_text` and `check_json_document`, and the DTO schemas in the API crate read the same policy, so the OpenAPI
document and the handler agree. `check_text` also rejects the NUL character, which PostgreSQL cannot store.

Use `baukit-test` in product tests:

- `check_limit_boundaries` checks payloads built at `limit - 1`, `limit`, and `limit + 1`.
- `baukit_core::limits::trimmed_unicode_scalar_count` and `compact_json_utf8_bytes` use the
  contract's text and document measurements.
- `LiveRowLimitAdapter` with `check_update_at_capacity` proves updates do not consume capacity.
- `LiveRowLimitAdapter` with `check_soft_delete_capacity_reuse` proves soft deletion releases a slot.
- `NamedIngress` with `check_ingress_reason_code_parity` invokes each write path and compares the
  reason code returned by the caller-supplied extractor.

Run row checks separately for per-owner and per-parent caps. Metrics for budget rejection or expensive
work may use only bounded, code-defined labels. Never use owner IDs, parent IDs, payload values, URLs,
request IDs, or error text as metric labels.

## Regenerate and verify

From the product root, format, export the schema, run the drift test, and regenerate TypeScript declarations:

```sh
cargo fmt --manifest-path backend/Cargo.toml --all
(cd backend && cargo run --bin openapi -- openapi.json) # also writes permissions.json with sign-in
(cd backend && cargo test --test integration openapi_drift)
baukit generate openapi-client
cargo test --manifest-path backend/Cargo.toml
```

`baukit generate openapi-client` writes the schema path and `generated/openapi.d.ts` declared in `baukit.toml`, using pnpm or npx. Update mobile/web call sites against those declarations and commit both generated artifacts. Never edit `backend/openapi.json` or `generated/openapi.d.ts` manually.

## Check for breaking changes

The drift test proves `backend/openapi.json` matches the code. It does not say whether the change breaks a client that already ships. This runs oasdiff on the working tree and the document at the newest `v*` tag below `HEAD`:

```sh
make contract-breaking
```

A removed path, a removed response field, a new required request field, a narrowed enum or a changed type is breaking. Mobile clients stay installed for months, so prefer an additive change: a new optional field, a new route, a new enum value the client ignores. When a break is the only way, version the route and keep the old one until no supported client calls it. Name each break in the pull request. Before 1.0 the command reports a break and passes. From 1.0, or with `[release] live = true`, it fails until `[openapi] breaking_waivers` in `baukit.toml` names the break with a reason and a date. A product without a tag compares with the merge base with `origin/main`, or with the first parent when `origin/main` already has `HEAD`.

## Check that responses match the document

A handler can return a body the document does not describe; utoipa only documents what you annotate. In the route's integration tests, check each response against the exported document with `baukit_test::assert_response_matches_openapi`, and each request body the test sends with `assert_request_matches_openapi`:

```rust
let document: serde_json::Value = serde_json::from_str(include_str!("../../../openapi.json"))?;
baukit_test::assert_response_matches_openapi(
    &document,
    &baukit_test::ObservedResponse {
        method: "POST",
        path: "/widgets/{id}",
        status: 201,
        content_type: Some("application/json"),
        body: &body,
    },
);
```

`path` is the documented path template, not the request URL. Cover one success and each documented error status of the route. A failure names the operation, the status and the JSON pointer that does not match.

A generated backend already does this for every route its tests send through the app: `backend/tests/support/openapi_responses.rs` has `conforming(router, document)`, a layer that checks every response to a documented operation, error envelopes included, and treats object schemas as closed, so an undeclared field fails. `tests/conformance.rs` and `tests/composed/support.rs` wrap the router with it. Send the new route's requests through those routers, or wrap your own test router with `conforming`, instead of calling the assertion by hand for each response.
