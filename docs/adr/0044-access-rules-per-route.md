# ADR 0044: One table per product says who may use each route, and a route without a rule is closed

## Status
Accepted, 2026-12-25.

## Context
A product serves its own apps, API tokens and AI assistants from one API. The apps act with the full rights of the
user who signed in. The others must get only what the user allowed. Three designs were compared:

- **A check in each handler or an extractor per route.** A handler that forgets it is open, and nobody reads the
  rules of a product in one place.
- **Rules taken from the OpenAPI document.** Routes outside the document, such as webhooks, the MCP endpoint and the
  browser session, would have no rule.
- **One table with a rule per route, checked by a layer around the router.** A route without a rule answers 403.

## Decision
- `AccessTable` in `baukit_auth::access` maps each method and path to `Public`, `SessionOnly` or `Granted` with
  permissions named `<resource>:<action>`. `enforce_access` applies it.
- A generated backend with sign-in has the table in `access.rs` of the API crate. Its router and every router that is
  merged late go through `protect_routes`, which adds the rate limiter and the table. A route that checks its caller
  itself is `Public` in the table.
- The API and the MCP tools use the same `Permission` constants.
- A caller is a session only when the token proves it. Clerk and WorkOS session tokens carry `sid`. Other providers
  have no such claim, so the product lists the OIDC clients of its own apps in `auth.first_party_clients`. A token of
  any other client is an agent.
- The table is the source of the OpenAPI document's `x-access` and scopes. `backend/permissions.json` lists every
  permission with its action and default, so a new permission is visible in review.
- A backend without sign-in has no table. It has no principal, so a rule could only say `Public`.

## Enforced by
- `AccessTable::new`. The API does not start when a documented operation has no rule.
- `enforce_access`. Any other route without a rule answers 403 to everyone.
- `backend/tests/composed/access.rs` of a generated product. It calls every route without the right it needs, checks
  that each late route has a rule, and compares `permissions.json` with the code.
- `backend/tests/openapi_drift.rs` for `x-access` and the scopes.

## Consequences
A new route needs a rule before it answers anyone. A method that a path does not have answers 403 instead of 405.

A product whose OIDC client is missing from `auth.first_party_clients` locks out its own app: every `SessionOnly` route
answers 403, and so does every other one that needs a permission the token does not carry. The testing and production
values must name the web and mobile clients of that environment. The client of an enabled browser session counts
without an entry.

The table says nothing about rows. Queries still put the owner into the `WHERE` clause.

## History
- 2026-12-25: accepted.
