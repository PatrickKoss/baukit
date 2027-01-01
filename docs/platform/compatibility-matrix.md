# Dependency compatibility matrix

**Status:** Adopted.
**Home:** this repository; updated by the release train, not by hand-edits in products.

This table records the tested baseline. The committed lockfiles record exact resolutions. Third-party Rust manifests use caret requirements with tested minimums, so products can take compatible updates in their own lockfiles without a Baukit release. A requirement change must pass tests at the direct minimums and the newest compatible resolution. Internal `baukit-*` requirements stay exact because the crates release together.

The CHANGELOGs record what each release changed. This page records only the current baseline.

## Toolchain

| Tool | Tested baseline | Notes |
|---|---|---|
| Baukit | 0.55.0 | Crates, packages, templates and the chart release together at this version |
| Rust | 1.95.0 MSRV | CI-enforced with Rust 1.95; CI and the local gate pin 1.100.1 from `mise.toml` |
| Node | 26.15.1 | pinned via `mise.toml` and `typescript/.nvmrc`; Node types use major 26. Package engines still accept Node 24 and later. |
| Corepack | 0.37.0 | installed through mise locally and npm in CI; Node 26 does not bundle it |
| Java | Temurin 25.0.4.1+1 | `mise.toml` pins `25.0.4+101.0.LTS` (the Adoptium API version); every Android CI job and the TLA+ models job install `25.0.4.1+1` via `scripts/ci-java.sh` from the GitHub release archive with a pinned SHA-256. Generated builds and Expo conformance builds grant native access to Android's Prefab tool. |
| Swift | 6.4.0 | pinned via `mise.toml`; compiler version checked on Linux |
| xtool | 1.20.1 | pinned via `mise.toml`; version checked on Linux, without a Darwin SDK or simulator |
| pnpm | 12.31.0 | pinned via `packageManager`; fresh generated web, mobile, and MCP lockfiles pass `--frozen-lockfile` |
| Turbo | 2 | |
| cargo-fuzz | 0.13.2 | pinned via `mise.toml`; the `fuzz` gate step runs each target with its oracle on nightly |
| Kani | 0.68.0 | pinned via `mise.toml`; `kani` runs on pull requests, `kani-full` nightly |
| Verus | 0.2026.12.06.d8ac11a | pinned via `mise.toml` with its bundled z3 |
| TLC | 1.7.4 | `tla2tools.jar` pinned in `deploy/tools.toml`; upstream rebuilds 1.8.0 at each commit, so its digest changes |

## Backend (Rust)

| Responsibility | Dependency | Tested baseline | Notes |
|---|---|---|---|
| Async runtime | Tokio | 1.x (latest at train cut) | |
| HTTP | Axum | 0.8 | Tower / Tower HTTP at Axum-compatible versions |
| Persistence | SQLx | 0.9 | PostgreSQL 18.7, `runtime-tokio`, rustls |
| Database | PostgreSQL | 18.7 | Alpine in tests and generated Compose; CNPG uses `18.7-system-trixie` for primary and restore clusters. |
| API description | Utoipa | 6 | |
| Traces | OpenTelemetry + tracing-opentelemetry | 0.33 + 0.34 | upgrade only as a matched set |
| Metrics | metrics + metrics-exporter-prometheus | latest compatible | one recorder per process |
| Logging | tracing + tracing-subscriber | latest compatible | |
| Configuration | config + dotenvy | chosen loader | Figment is not supported by the shared kit |
| Outbound HTTP | reqwest | 0.13, rustls with the platform verifier | |
| Auth | aws-lc-rs + JWKS | latest | Keycloak OIDC default; Clerk session-token adapter with `azp` validation; WorkOS AuthKit adapter bound to `client_id`. `ApiTokenStore` returns `ApiTokenStoreError` since 0.3.0. |
| Local object storage | RustFS | 1.0.7 | [Release 1.0.7](https://github.com/rustfs/rustfs/releases/tag/1.0.7), pinned by multi-platform image digest. Local Loki, PostHog and CNPG use path-style S3 with region `us-east-1`. |
| Development identity provider | Keycloak | 26.8.4 | Generated `compose.yaml` image; `make dev` reconciles the development realm from `realm-policy.json`. |
| Integration tests | testcontainers | 0.28.0 | `baukit-test` uses `GenericImage` and no longer depends on testcontainers-modules, whose 0.15.0 release requires 0.27. `baukit-test` pins `postgres:18.7-alpine`; templates and smoke deploys use the same image. |
| Sync revisions | `baukit-sync` | 0.32.0 | Per-owner revision allocation, locking revision reads, tombstone purge horizons with a pull-cursor guard, the syncable-table column convention, and a `user_id` to `owner_id` migration. SQLx 0.9 and PostgreSQL behind the `sqlx-postgres` feature; the hybrid logical clock needs neither. |
| Provider connectors | `baukit-integrations` | 0.32.0 | Contract-only connector port, cursor-paged pages, and `baukit-http` retry classes; no SQLx, no HTTP client. |
| Resilience | `baukit-resilience` | 0.32.0 | Circuit breaker, jittered backoff, deadlines and a stale-on-error cache. `baukit-egress` keeps a breaker and a deadline per destination, `baukit-http` carries request deadlines, and `baukit-jobs` retries with the jittered backoff. |

## PostgreSQL 18 storage and compatibility

Docker Official Image containers mount `/var/lib/postgresql` and keep data at
`/var/lib/postgresql/18/docker`. CNPG manages its own PVC mounts. Recreate local
volumes and PVCs for the major-version change because no product is live.
Existing PostgreSQL data needs dump/restore or `pg_upgrade` if it must be kept.
See the [image storage contract](https://hub.docker.com/_/postgres#pgdata).

PostgreSQL 18 enables data checksums for new clusters and deprecates MD5
password authentication. Keep checksums enabled and use the default
`scram-sha-256` password encryption. SQLx 0.9 migrations and role setup are
checked against 18.7 in the Docker suites. Baukit migrations do not use implicit
generated columns, unlogged partitioned tables, or the removed statistics
columns. See the [PostgreSQL 18 release notes](https://www.postgresql.org/docs/18/release-18.html).

## Cross-runtime contracts

| Responsibility | Rust and TypeScript packages | Tested baseline | Notes |
|---|---|---|---|
| Suite event envelope | `baukit-events` and `@baukit/events` | 0.32.0 | Version 1 envelope, stable validation codes, seven-day replay boundary, and one fixture corpus exercised in both languages. |

## Frontend (TypeScript)

| Responsibility | Dependency | Tested baseline | Notes |
|---|---|---|---|
| Mobile runtime | Expo SDK | 57.0.34 (RN 0.86.3, React 19.2.3) | React/RN versions follow the Expo SDK, verified with Expo Doctor |
| Mobile navigation | Expo Router | 57.0.32 | Generated mobile template baseline with Expo Router and `Stack.Protected` in the auth overlay; `react-native-screens` 4.31.0 (listed in `expo.install.exclude`, because Expo SDK 57 pins `~4.26.0`, which crashes on some Android cold launches; the fix is in 4.28.0), `react-native-safe-area-context` 5.7.0, `react-native-reanimated` 4.5.1, `react-native-worklets` 0.10.1, and `react-native-gesture-handler` 2.32.0. |
| Remote state | TanStack Query | 5 | |
| Web routing | TanStack Router | current v1 | re-verify TanStack Start status separately |
| Local state | Zustand | 5 | |
| Accessibility behavior | `@baukit/a11y-core` | 0.32.0 | Overlay focus, inert, announcements and reduced motion (both also on the `/web` entry). React peer range is `^19.2.0`; React Native is optional, and a plain web app imports `@baukit/a11y-core/web` instead. |
| Localization behavior | `@baukit/localization-core` | 0.32.0 | Locale resolution, catalog key comparison, stable-code localization, timezone-safe civil-date arithmetic, and local-time resolution with required gap and fold policies. |
| Local notification planning | `@baukit/notifications-core` | 0.32.0 | Zoned occurrence resolution through `resolveZonedLocalTime`, horizon filtering, deterministic keep, cancel, and schedule sets, and owner-scoped replacement over a platform port. Removes the reminders of an account that leaves. No dependencies besides `@baukit/localization-core`. |
| Local notification delivery | `@baukit/notifications-expo` / `expo-notifications` | 0.32.0 / 57.0.26 | Optional adapter. Imports only types from `expo-notifications`; the product passes the module in. DATE triggers, per-item results, removal of selected planned and shown notifications, no cancel-all. |
| Mobile purchases | `@baukit/purchases-core` / `@baukit/purchases-revenuecat` / `react-native-purchases` | 0.32.0 / 0.32.0 / 10.16.2 | Store-neutral flow gated on the backend-verified entitlement. The adapter imports only types from `react-native-purchases`; the app passes the module in. No config plugin. `useFeature` returns `FeatureAccess`, `PurchasesProvider` requires `productId`, and the entitlement comes from the kit's `GET /me/entitlement`. |
| Platform plan kit | `baukit-suite` `platform` / `@baukit/suite-client` | 0.32.0 / 0.32.0 | `AccountPlan`, `require_feature` and the `/me/entitlement` and `/me/credits` router. The bucketed `CreditBalance` reads `total` and `packs[].available`, and the hub must serve that balance and the `billing` ticket claim. Upgrade the hub first. |
| Preference behavior | `@baukit/preferences-core` | 0.32.0 | Identity guard and repository store, with `null` repository records treated as missing. |
| Node device authentication | `@baukit/auth-node` | 0.32.0 | Node 24 OIDC device authorization with S256 PKCE, bounded responses and timeouts, refresh rotation, and a locked local profile cache. Plain HTTP requires an explicit loopback-only development policy. The `/keycloak-testing` entry holds Keycloak e2e helpers. |
| Provider registry | `@baukit/integrations-client` | 0.32.0 | Typed product connectors, stable registration order, and immutable connection-state overlays. |
| Client sync primitives | `@baukit/sync-client` | 0.32.0 | Scheduler with optional retry, request-function and HTTP transports, status store with a count of refused rows, push-batch ranking, a persisted hybrid logical clock, and conformance cases for refused rows and tombstone horizons. The optional `@baukit/sync-client/messages` entry needs `@baukit/localization-core`. The optional `@baukit/sync-client/expo` entry uses Expo Network 57.0.3 and React Native 0.86.3. The optional `@baukit/sync-client/requests` entry keeps single requests until the server has done them and needs `@baukit/api-runtime` and `@baukit/data-contracts`. The root entry loads none of them and no React. |
| PWA cache strategy | `@baukit/pwa-web` | 0.32.0 | ESM and CJS builds, request classification, `navigationFallback`, and strategy execution and storage of first-visit files for a product-owned service worker; depends only on `@baukit/type-guards` and uses no service-worker globals. |
| MCP server | `rmcp` | 3.17.1 | `--mcp --backend --auth oidc` generates Rust Streamable HTTP with resource OAuth and service ports. |
| Web build | Vite | 8.4.6 | |
| Styling | Tailwind CSS | 4 | |
| Web persistence | `@baukit/data-contracts-dexie` / Dexie | 4.4.7 | only when offline is enabled; Chromium and WebKit conformance-tested |
| Native scoped persistence digest | `expo-crypto` | 57.0.4 | Expo adapter injected into the identity-scoping contract |
| Copy of a new API token on phones | `expo-clipboard` | 57.0.2 | Only products with a backend and sign-in; Android and iOS get no mark that hides the text from the clipboard preview |
| Hidden picture in Android's list of recent apps | Expo local module `recent-apps-picture` | in the product | Only products with a backend and sign-in, while the secret of a new API token is shown. `setRecentsScreenshotEnabled` from Android 13, `FLAG_SECURE` before |
| Shared and picked file copies on phones | `expo-file-system` / `expo-sharing` | 57.0.7 / 57.0.27 | Optional peers of `@baukit/data-contracts/shared-files-expo` |
| Native accessibility lint | `eslint-plugin-react-native-a11y` + `@eslint/compat` | 3.5.1 + 2.1.1 | Generated mobile template lint baseline on ESLint 10; the plugin declares an ESLint 8 peer, so the template allows ESLint 10 through `:peer` overrides in `pnpm-workspace.yaml` |
| Web accessibility checks | axe-core | 4.13.0 | Serious/critical jsdom scan seam; contrast remains a real-browser check |
| Web e2e | Playwright | 1.66.1 | Chromium 161.0.8219.4 (revision 1260) and WebKit 27.2 (revision 2413) |
| Android native compile | Expo prebuild + Gradle | API 36, build-tools 36.0.0, Temurin 25.0.4.1+1 | Blocking for relevant generated-product and Baukit fixture changes |
| Native e2e | Maestro | 2.14.0 | Pinned in the generated `mobile/scripts/qa/install-maestro.sh`. Configurable for product-owned critical paths; scheduled/manual in products, not part of the universal pull-request promise |
| iOS native compile | Xcode + iOS Simulator | Xcode 27.2, hosted image `xcode-27` | Scheduled/manual in products. Baukit's CI builds the generated app and runs its Maestro flows without sign-in, and the SQLite and notifications conformance apps, the last one on iOS 26.5 with Xcode 26.6 and the `macos-26` image. Sign-in and API flows need a Mac with Docker. Linux is recorded as blocked, never as a passing skip. |

## Dependencies kept on a compatible line

The table records retained dependency lines and the available upstream
releases.

| Dependency | Available stable release | Reason for the current line |
|---|---|---|
| TypeScript | 7.1.2 | typescript-eslint 8.79.0 accepts TypeScript below 6.1. |
| Expo SDK | 58 | Baukit stays on SDK 57.0.34. SDK 58 moves React Native and every native package at once, so it is its own update. |
| React Native | 0.89.1 | Expo SDK 57 uses 0.86.3, including the Babel and Jest presets. |
| React on mobile | 19.3.1 | Expo SDK 57 uses 19.2.3. Web uses 19.3.1. |
| Jest and @jest/globals | 30.5.2 | jest-expo 57 and the React Native Jest preset use Jest 29. Types use @types/jest 29.5.14. |
| Babel | 8.1.9 | The React Native Babel preset uses Babel 7 plugins. |
| test-renderer | 1.3.4 | Its React reconciler requires React 19.3. The Expo set uses React 19.2. |
| AsyncStorage | 3.2.1 | The [Expo SDK 57 bundle](https://github.com/expo/expo/blob/sdk-57/packages/expo/bundledNativeModules.json) uses 2.2.0 for Expo Go. Version 3 uses a new native module. |
| Gesture Handler | 3.5.2 | Expo SDK 57 uses 2.32.0 with its navigation packages. |
| Reanimated / Worklets | 4.9.0 / 0.15.0 | Expo SDK 57 uses 4.5.1 / 0.10.1. Screens 4.26.2 and Safe Area Context 5.7.0 stay on the same SDK baseline. |
| Gradle / AGP / Kotlin / NDK | 9.8.2 / 9.5.0 / 2.4.21 / r29 | Baukit pins none of them. The Expo SDK 57 template generates Gradle 9.3.1, and React Native 0.86.3 pins AGP 8.12.0, Kotlin 2.1.20, and NDK 27.1.12297006. Overriding them would go past what Expo SDK 57 supports. |
| Java | Temurin 27 | Expo SDK 57 generates Gradle 9.3.1. [Java 27 requires Gradle 9.8](https://docs.gradle.org/current/userguide/compatibility.html), so Android builds use Temurin 25.0.4.1+1. Gradle supports Java 25 since 9.1.0. |
| PostgreSQL | 18.7 | PostgreSQL stays on 18.x. Version 19 is still in beta. PostHog's separate database stays on 14.x, currently 14.25. |
| Keycloak | 26.8.4 | The theme matrix covers 26.7.5 and 26.8.4. |

Platform charts and images follow their newest stable release, majors included,
since v0.26.0. PostHog stays on its last published chart, 30.46.0, with
ClickHouse 22.8.21.38 and Redis 6.2.24, the newest releases inside PostHog's
supported ranges.

## Update rules

- The matrix changes only through a release-train PR in the baukit repository that runs the full test suite (unit, conformance, generated-fixture matrix) against the new versions.
- Renovate proposes baseline updates into baukit. Products pin Baukit crates exactly and can update third-party Rust dependencies within the declared caret ranges using their own lockfiles. Dependencies outside those ranges need a Baukit compatibility update.
- The upgrade-sensitive sets (OpenTelemetry crates; Expo/React/React Native) are always updated as grouped PRs.
