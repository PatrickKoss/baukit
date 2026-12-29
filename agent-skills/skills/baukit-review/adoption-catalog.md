# Adoption catalog

The adoption lane of `baukit-review` reads this list. Each row is a baukit unit a product should use instead
of writing its own. The rows mirror the crate and package tables in baukit's `docs/guide/README.md`; the guide
page named in each row shows how to wire the unit.

## Rust crates

| Crate | What it does | Guide page |
|---|---|---|
| `baukit-runtime` | Process lifecycle, graceful drain, supervised background tasks and listener composition. | Backend |
| `baukit-config` | Layered file and environment config with validation and secret wrappers that refuse to print. | Backend |
| `baukit-http` | Axum middleware, the error envelope, upstream retry classification, CORS, the default cache policy and receipts of keyed writes. | Backend |
| `baukit-ops` | Separate liveness, readiness, metrics and build-info endpoints on a private listener. | Backend |
| `baukit-telemetry` | Structured logs, OpenTelemetry traces and Prometheus metrics from one builder. | Observability |
| `baukit-openapi` | Utoipa metadata, deterministic schema output and drift checks. | Backend |
| `baukit-core` | Dependency-light vocabulary shared by the other crates, plus optional keyset pagination. | Backend |
| `baukit-auth` | OIDC, Clerk and WorkOS verification, personal access tokens and Axum principal extraction. | Authentication |
| `baukit-sync` | Per-owner revision allocation, pull windows and tombstone purges for offline clients. | Data and sync |
| `baukit-jobs` | Durable PostgreSQL outbox and supervised workers. | Jobs |
| `baukit-mcp` | OAuth-protected Streamable HTTP MCP with scoped tool ports, resource metadata, body limits and quotas. | Remote MCP |
| `baukit-suite` | Peer linking, signed event delivery and transactional ingestion. | Suite and platform |
| `baukit-events` | Versioned event envelope with stable validation codes. | Suite and platform |
| `baukit-integrations` | Connector contract for cursor-paged imports, verified webhooks and connection health. | Integrations |
| `baukit-credential-vault` | Versioned AES-256-GCM encryption behind a storage-neutral port. | Integrations |
| `baukit-push` | Provider-neutral push delivery with an Expo adapter, a device registry and daily delivery claims. | Push and notifications |
| `baukit-erasure` | Transactional profile erasure, keyed receipts and fences, and durable identity account deletion. | Privacy |
| `baukit-data-subject` | Data-subject wire types, identifier normalization and Ed25519 DSSE receipts. | Privacy |
| `baukit-audit` | Tamper-evident audit log: a hash chain per tenant, append-only triggers, retention per data class and a daily verify job. | Privacy |
| `baukit-egress` | Outbound HTTP client that pins DNS answers to allowed addresses. | Outbound HTTP and limits |
| `baukit-resilience` | Circuit breaker, jittered backoff, deadlines and a stale-on-error cache. | Outbound HTTP and limits |
| `baukit-ratelimit` | Redis token buckets keyed by identity or client IP. | Outbound HTTP and limits |
| `baukit-test` | Docker PostgreSQL, Redis and Keycloak fixtures, a mock OIDC issuer and conformance suites. | Backend |
| `baukit-trace` | Trace events for TLA+ trace validation, written by tests and absent from production builds. | Quality gates |

## TypeScript packages

| Package | What it does | Guide page |
|---|---|---|
| `@baukit/api-runtime` | Auth and request-ID headers, trace propagation, normalized errors and safe retries. | Backend |
| `@baukit/auth-web` | Browser sign-in through the browser-session BFF, plus Clerk and WorkOS adapters. | Authentication |
| `@baukit/auth-native` | Native OIDC PKCE, Clerk and WorkOS adapters with refresh rotation. | Authentication |
| `@baukit/auth-node` | OIDC device authorization with S256 PKCE, bounded polling, refresh rotation and a locked profile cache. | Authentication |
| `@baukit/trace-validation` | Trace events for TLA+ trace validation from TypeScript tests; a dev dependency only. | Quality gates |
| `@baukit/data-contracts` | Local storage contracts plus conformance suites you run against your adapter. | Data and sync |
| `@baukit/data-contracts-dexie` | IndexedDB adapter for the data contracts, checked in real browsers. | Data and sync |
| `@baukit/data-contracts-expo-sqlite` | Expo SQLite adapter for the data contracts, checked on an Android device. | Data and sync |
| `@baukit/sync-client` | Sync scheduling, transport, status store and push-batch ordering. | Data and sync |
| `@baukit/suite-client` | Suite linking, authorization and connected-app state for web and native clients. | Suite and platform |
| `@baukit/events` | Zod schemas for the envelope that `baukit-events` speaks. | Suite and platform |
| `@baukit/purchases-core` | Store-neutral purchase flow that gates features on the backend-verified entitlement. | Suite and platform |
| `@baukit/purchases-revenuecat` | RevenueCat adapter for `@baukit/purchases-core`. | Suite and platform |
| `@baukit/integrations-client` | Connection health, OAuth session coordination and a provider registry. | Integrations |
| `@baukit/notifications-core` | Local notification planning across DST and time zones. | Push and notifications |
| `@baukit/notifications-expo` | Expo adapter that replaces only the notification requests one namespace owns. | Push and notifications |
| `@baukit/analytics-core` | Typed analytics events with consent and privacy controls. | Frontend |
| `@baukit/analytics-posthog-web` | PostHog transport for `@baukit/analytics-core` on the web. | Frontend |
| `@baukit/analytics-posthog-native` | PostHog transport for `@baukit/analytics-core` in React Native. | Frontend |
| `@baukit/ui-tokens` | Design-token schema, contrast checks, CSS and React Native compilers and a `no-raw-color` eslint rule. | Frontend |
| `@baukit/a11y-core` | Focus traps, inert backgrounds, announcements and reduced motion on web and native, and a view that keeps fields above the keyboard on native. | Frontend |
| `@baukit/navigation` | Collapsible navigation for React DOM and React Native with product-owned routes and tokens. | Frontend |
| `@baukit/localization-core` | Locale resolution, formatting policy and time-zone-safe civil-date math. | Frontend |
| `@baukit/preferences-core` | Identity-guarded preference controller. | Frontend |
| `@baukit/pwa-web` | Request classification, cache strategies and the files of each build for a service worker you own. | Frontend |
| `@baukit/csp` | Content Security Policy builder and security headers for web builds. | Frontend |
| `@baukit/type-guards` | Runtime type guards for parsing unknown JSON, and errors with a typed code. | Frontend |
| `@baukit/async` | Background promises, retryable one-time loads and React hooks for async state. | Frontend |
| `@baukit/telemetry-web` | Browser error reports to the API relay, with a root error boundary. | Observability |
| `@baukit/telemetry-native` | React Native `ErrorUtils` reports to the same relay. | Observability |
| `@baukit/eslint-config` | Shared ESLint flat configs for baukit packages and products. | Frontend |

## Signs of hand-rolled code

- A `reqwest::Client` built outside `baukit-egress`.
- A retry loop, backoff or breaker written by hand instead of `baukit-resilience`.
- A counter or token bucket in Redis or memory instead of `baukit-ratelimit`.
- `tokio::spawn` for work that must survive a restart instead of the `baukit-jobs` outbox.
- JWT parsing or JWKS fetching instead of `baukit-auth`.
- An audit table without a hash chain instead of `baukit-audit`.
- `as unknown as T` or a local `isRecord` instead of `@baukit/type-guards`.
- A `fetch` wrapper that adds auth and request-id headers instead of `@baukit/api-runtime`.
- A token in `localStorage`, `sessionStorage` or IndexedDB instead of `@baukit/auth-web`.
- Local date math across time zones instead of `@baukit/localization-core`.
- A raw color literal in a component instead of `@baukit/ui-tokens`.
