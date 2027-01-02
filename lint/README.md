# Pattern rules

`lint/ast-grep/` holds project-specific [ast-grep](https://ast-grep.github.io) rules for Rust and
TypeScript. They catch patterns that clippy and typescript-eslint do not: secrets in derived `Debug`,
raw `reqwest` clients, SQL built with `format!`, double casts, tokens in web storage and raw HTML
injection. baukit ships the same rules to every product.

| Rule | Severity | Flags |
|---|---|---|
| `rust-secret-debug` | error | `#[derive(Debug)]` on a type with a secret-named `String`, `Vec<u8>` or `&str` field |
| `rust-raw-http-client` | error | `reqwest::Client::new/builder`, `ClientBuilder::new`, `reqwest::get` outside `adapters/egress` |
| `rust-raw-server` | error | `axum::serve`, `into_make_service` or `into_make_service_with_connect_info` outside baukit-http and baukit-runtime |
| `rust-raw-db` | error | `sqlx::query*` macros and functions, `PgPool::connect*` or `PgPoolOptions::new` in product code outside `adapters/`, `*-postgres` crates, SQLite modules, `migrations/` and `scripts/` |
| `rust-raw-redis` | error | a `redis::` path or `use redis` outside the baukit-ratelimit Redis store (`redis_store`) and `adapters/` |
| `rust-raw-net-client` | error | `TcpStream::connect`, `hyper`/`hyper_util` client paths or `tonic` channels and endpoints outside baukit-egress. gRPC over TCP passes through `baukit_egress::GuardedGrpcChannel`. Unix-domain sockets pass through `UnixStream` or `baukit_egress::UnixSocketChannel` |
| `rust-sql-format` | error | `format!` that builds SQL (statements and fragments such as predicates, `ORDER BY`, text with `$1`) and interpolates anything but a SCREAMING_CASE constant |
| `rust-sql-splice` | error | `replacen`, `split_once`, `rsplit_once`, `find` on a `" WHERE "` text |
| `rust-sql-include-replace` | error | `replace` or `replacen` with a slot or placeholder literal (`{x}`, `$1`, `__X__`) on SQL from `include_str!("*.sql")`, direct or let-bound |
| `rust-sql-assert-safe` | error | `AssertSqlSafe(...)` outside tests |
| `rust-sql-format-const` | error | `format!` with a captured `{IDENT}` and an uppercase `SELECT`, `FROM` or `WHERE` |
| `rust-sql-unscoped-by-id` | error | a `SELECT` or `DELETE` literal that filters by `WHERE id = $1` alone, in a function that takes an id and neither an owner nor a transaction or connection. It skips updates, `FOR UPDATE` locks, a query that only returns the owner column, tests and the tables under `[patterns.global-tables]` in `baukit-check.toml` |
| `rust-sql-limited-lock-in-subquery` | error | an `UPDATE` or `DELETE` whose `IN (SELECT ...)` or `ANY (SELECT ...)` has both a `LIMIT` and a lock such as `FOR UPDATE`. `baukit check patterns` also reads `.sql` files for it |
| `rust-email-claim-unverified` | error | `profile_claim("email")`, `profile_claims().get("email")` or a local `claim("email")` in a function that never names `email_verified`, outside tests |
| `rust-egress-error-catch-all` | error | a `match` with an `EgressError::` arm whose `_` or `Err(_)` arm returns another error, in a function that never names `CircuitOpen`. It skips arms that pass the error on or answer `None`, `true`, `false` or a `ReadinessError`, and tests. It misses `let ... else` on `EgressError` and a `match` on a product's own error |
| `rust-async-trait` | error | `#[async_trait]` outside tests; declare `fn op(&self) -> impl Future<Output = T> + Send` |
| `rust-dyn-port` | error | `Arc<dyn T>`, `Box<dyn T>`, `&dyn T` in fields, parameters, return types and type aliases; not `*Error`, `Any`, `Fn*`, `Future`, direct elements of a `Vec`, slice or map, or method signatures in `impl Trait for Type` |
| `rust-boxed-future` | error | `Pin<Box<dyn Future>>` or `BoxFuture` outside a trait named `Dyn*`, its impls, an impl's `type Future`, and the return type of `call` in an impl of `object_store::client::HttpService` |
| `rust-rc-refcell` | error | `Rc<RefCell<_>>` outside tests |
| `rust-box-leak` | error | `Box::leak` outside tests |
| `rust-clone-call` | error | `Clone::clone(x)` outside tests |
| `rust-ambient-time-rng` | error | `SystemTime::now`, std `Instant::now`, `Utc::now`, `Timestamp::now`, `thread_rng` and `rand::rng` outside adapter crates and modules (`adapters/`, the `-api`, `-bin`, `-postgres`, `-worker` and `-mcp` crates, `baukit-core/src/clock.rs`, the crates listed under `[patterns.adapter-crates]` in `baukit-check.toml`) and tests. It scans only `backend/crates/`, `rust/crates/` and `cli/src/`, so fakes and test servers elsewhere are out of scope. std `Instant::now` stays flagged for metric durations too, because a simulation cannot replay a timeout or TTL measured with it; `tokio::time::Instant` is allowed because it follows paused test time |
| `ts-double-cast` | error | `as unknown as T` outside tests |
| `ts-token-web-storage` | error | token-like keys or values in `localStorage`/`sessionStorage`, token puts into IndexedDB |
| `ts-dangerous-html` | error | `dangerouslySetInnerHTML`, `innerHTML =`/`outerHTML =` with non-constant values |
| `js-skip-waiting`, `ts-skip-waiting` | error | a `skipWaiting()` call outside a `message` listener and outside tests, in JavaScript and in TypeScript. `createBuildCache` of `@baukit/pwa-web` lets the new worker wait until the tabs of the old build are closed |

Each rule's `message` says what to do instead and its `note` says why.

`baukit check protocols` runs two more, `proto-ts-weblock` for `locks.request(...)` and
`proto-ts-broadcast` for `new BroadcastChannel(...)`. They pass once `models/protocols.toml` lists the
function; see [Protocols](../docs/guide/cli.md#protocols).

`baukit check web-image-inputs` runs `web-image-ts` and `web-image-js` over the TypeScript and
JavaScript files under `web/` that `pnpm build` reads, to find relative module specifiers that leave
`web/` without being copied into the web image.

The Rust rules follow a name through its import. They find `use tonic::{transport::{Channel}}`,
`use reqwest::Client as Http` with `Http::new()`, and `use axum as web` with `web::serve(..)`. The
shared rules in `lint/ast-grep/utils/` do that. They read one file at a time, so a `pub use` or a
`type` alias that renames a client in another file hides it.

`rust-raw-server`, `rust-raw-db`, `rust-raw-redis` and `rust-raw-net-client` keep inbound requests,
database calls, cache calls and outbound calls on code paths that open spans. `rust-raw-db` also accepts
baukit's own Postgres modules: files named `postgres.rs`, `postgres_*.rs` or `store.rs`, directories
named `postgres/` or `store/`, and the `sqlx-postgres` modules of baukit-sync, baukit-suite's inbox
trace and baukit-trace's database sink. An adapter that reads a SQLite file, such as a vulnerability
database, keeps its queries in files named `sqlite.rs` or `sqlite_*.rs` or in a directory `sqlite/`.

### ESLint rules

ESLint runs the rules that need types or data flow. `@baukit/eslint-config` ships them, and
`baukit-lint-audit` fails when a package turns one off.

| Rule | Flags |
|---|---|
| `baukit/no-bare-router-back` | `router.back()` of Expo Router in a function that never asks `canGoBack`, in mobile apps only |
| `baukit/no-cast-env` | `(process.env as Env).EXPO_PUBLIC_X`, in mobile apps only |
| `baukit/no-catch-only-expect` | a test whose `expect` only runs when the code throws |
| `baukit/no-deferred-set-state` | a state update that an effect puts in a microtask |
| `baukit/no-discarded-error` | a `catch` that sets state or does nothing, without the error |
| `baukit/no-empty-expect` | `expect(x)` without a matcher |
| `baukit/no-error-message-text` | `error.message` as a text for users, in apps only |
| `baukit/no-hidden-parameter-tab` | a `Tabs.Screen` with a parameter in its name and `href: null`, in mobile apps only |
| `baukit/no-hook-result-prop` | a prop typed `ReturnType<typeof useX>` |
| `baukit/no-local-type-guard` | a local copy of `isRecord` |
| `baukit/no-missing-device-crypto` | the global `crypto` without a test for it, and `v4`, `v7` and other random functions of `uuid`, in mobile apps and in `deviceFiles` of a library |
| `baukit/no-missing-hermes-api` | a call to an API that Hermes lacks, such as `signal.throwIfAborted()`, `toSorted()` or `new Intl.PluralRules()`, without a test for it, in mobile apps and in `deviceFiles` of a library |
| `baukit/no-number-fallback` | `Number(x) \|\| y`, which replaces a 0 |
| `baukit/no-partial-fake` | `as unknown as T` in tests |
| `baukit/no-react-mock` | a test that mocks `react` |
| `baukit/no-setter-bag` | a type with 3 or more `Dispatch` fields |
| `baukit/no-sticky-rejection` | `this.loading ??= load()` that keeps a failed load |
| `baukit/no-test-branch` | `NODE_ENV === 'test'` |
| `baukit/no-text-instant-order` | `a.created_at < b.created_at` and `localeCompare` between two strings, except two fields of one record and a field that its own file fills with `toISOString()` |
| `baukit/no-unchecked-fixture` | `JSON.parse(...) as T` in tests |
| `baukit/no-updater-side-effect` | a call with an unused result in a `useState` updater |
| `baukit/no-utc-day` | `created_at.slice(0, 10)`; in mobile apps also the first 10 characters of `new Date().toISOString()`, direct or through a variable |
| `baukit/prefer-async-action` | `setBusy(true)` with `finally { setBusy(false) }` |
| `baukit/secure-store-accessible` | a `setItem` or `setItemAsync` of `expo-secure-store` whose options do not name `keychainAccessible`, or the whole module handed to other code |
| `baukit/secure-store-key` | a SecureStore key with a character other than letters, digits, `.`, `-` and `_`, in mobile apps only |
| `baukit/stable-async-load` | a load function that is new on every render |
| `baukit/tabs-back-behavior` | `Tabs` of Expo Router without `backBehavior`, in mobile apps only |
| `baukit/typed-error-code` | `new Error('some_code')` and comparing `error.message` |

The [package README](../typescript/packages/eslint-config/README.md) names the helper each rule points
to and lists the rules from ESLint plugins.

`webApp` and `mobileApp` also keep the domain layer pure. In `**/src/domain/**` and
`**/packages/*domain*/**`, `no-restricted-imports` rejects React, React Native, Expo, Dexie,
`@baukit/api-runtime` and HTTP clients, type-only imports and subpaths included, and
`no-restricted-globals` rejects `fetch`, `window`, `document`, `localStorage` and `sessionStorage`.
Domain code gets plain data or a port from an adapter. The audit reports an app that turns either
rule off or weakens it for any domain file.

### Operability rules

The `ob-` rules carry the operability contract, numbered OB-L1 to OB-L12.
`baukit check operability` runs them; `baukit check patterns` runs only the `rust-` and `ts-` rules.
The Rust rules skip tests the same way: `tests/`, `benches/`, `examples/`, `tests.rs`, `*_tests.rs`,
`tests_*.rs`, `*_test.rs`, `baukit-test`, `*-test-support` and `#[cfg(test)]` modules.

| Rule | ID | Flags |
|---|---|---|
| `ob-log-format` | OB-L1 | a `{...}` placeholder in the message of `trace!`, `debug!`, `info!`, `warn!`, `error!` or `event!` (`info!("user {id}")`, `info!("user {}", id)`); field values and `target:` are not messages, and `{{` is a literal brace |
| `ob-adapter-span` | OB-L2 | an `async fn`, or a `fn` returning `impl Future`, in an `impl Trait for Type` in an adapter path, without `#[tracing::instrument(skip_all, err(level = "warn"))]` (`skip_all` alone when the return type has no `Result`; the level may be `"warn"`, `"WARN"` or `Level::WARN`). Bare `err` and `err(level = "error")` fail, because the HTTP boundary already logs the one ERROR line per failed request; axum `FromRequestParts` and `FromRequest` impls are exempt because they run inside the request span. A method that can refuse a request by a product rule carries `skip_all` alone when its whole body is one `log_failure(..)` call from `baukit_trace`, which logs a refusal at INFO and a fault at WARN; `err(level = "info")` fails |
| `ob-service-span` | OB-L3 | the same for a `pub` method of an inherent impl and every method of a trait impl in a service path; the attribute may not set `name =`, so the span carries the method name |
| `ob-spawn-span` | OB-L4 | `tokio::spawn`, `tokio::task::spawn`, `task::spawn`, `spawn` imported from tokio, and `x.spawn(f)` / `x.spawn_local(f)` (`JoinSet`, `Handle`) whose argument does not end in `.instrument(..)` or `.in_current_span()`; closures (`std::thread`) are not futures and pass |
| `ob-loop-heartbeat` | OB-L5 | the outermost `loop` or `while` that calls `sleep`, `sleep_until` or `.tick()` and neither awaits an event source, ends with a result nor checks a deadline, outside `baukit-*`, `*-load`, `load`, `xtask`, `tools`, `test-support`, `*-cli`, `fake-*`, `*-fake` and `fakes` directories; run the work as a `baukit-jobs` recurring job or through `baukit_runtime::supervised_loop` |
| `ob-metric-label` | OB-L6 | a `counter!`, `gauge!` or `histogram!` label value that is not a string literal, a SCREAMING_CASE constant, or a call ending in `.as_str()` or `.as_label()` |
| `ob-log-secret-field` | OB-L7 | a field name in a tracing event or span macro that contains `email`, `token`, `password`, `authorization`, `cookie` or `secret` (any case, so `access_token` and `client_secret` too): `name = v`, `a.name = v`, `%name`, `?name` and the bare `name` shorthand |
| `ob-raw-fetch` | OB-L8 | a call to the global `fetch`, and `globalThis.fetch`, `window.fetch` or `self.fetch` read as a value, in TypeScript; a function that takes `fetch` as a parameter may call it |
| `ob-log-debug-field` | OB-L12 | a `[debug]` field from `lint/log-fields.toml` in `info!`, `warn!`, `error!`, `event!`, `span!` and their `_span!` forms, or in `#[instrument(fields(..))]`; `debug!`, `trace!`, `Level::DEBUG` and `level = "debug"` pass |
| `ob-log-never-field` | OB-L12 | a `[never]` field (`ip`, `user_agent`, `device_id` and their OpenTelemetry names) in any tracing macro or `#[instrument(fields(..))]` |
| `ob-ts-debug-field` | OB-L12 | a `[debug]` field, snake_case, camelCase or dotted, as a key of a client telemetry attribute object outside `buildDebugAttributes` |
| `ob-ts-never-field` | OB-L12 | a `[never]` field as a key of a client telemetry attribute object, `buildDebugAttributes` included |

The TypeScript rules skip `*.test.ts(x)`, `*.spec.ts(x)`, `__tests__/`, `test/`, `tests/`, `e2e/`,
`test-utils/`, `test-support/` and `testing/`.

OB-L8 treats every TypeScript file as app code except the packages that implement a transport, which
the rule names by path: `api-runtime` (the client everything else calls), `telemetry-*` (the OTLP
exporter), `pwa-web` (the service worker answers the browser's own requests) and `auth-web`,
`auth-node`, `auth-native` (they talk to the identity provider, which must not get the product's
`traceparent`). Product `web/` and `mobile/` sources take a `FetchImplementation` from
`createApiRuntime` instead.

`lint/log-fields.toml` is the field list for OB-L12. `[debug]` holds what may carry personal data
(error text, stacks, owner ids, table and column names, provider details, navigation steps), and
`[never]` holds what identifies a person or a device. The four rules spell out the same names; a CLI
test generates a log line and an attribute object for every name in the file and fails when a rule
misses one, so edit the file and the rules together. On the client a telemetry attribute object is
an object passed to `setAttributes`, `addEvent`, `recordException`, `startSpan`, `startActiveSpan`,
`emit`, `captureException`, `captureMessage` or `reportError`, an object bound to a name ending in
`attributes`, an object built in a function whose name ends in `Attributes`, and the first argument
of `setAttribute`. `buildDebugAttributes` in `@baukit/telemetry-web` and `@baukit/telemetry-native`
runs only in a support session the user starts.

`baukit check operability` also checks OB-L10 without ast-grep (`ob-domain-tracing`): the
`Cargo.toml` of a crate whose directory ends in `-domain`, and of `baukit-core`, may not list
`tracing` or a `tracing-*` crate under `[dependencies]` or `[build-dependencies]`, including renamed
and `[target.*]` entries. Dev-dependencies are allowed. In a generated product that is
`backend/crates/<app>-domain`. In baukit, `baukit-core` is the one domain crate: it holds the
framework-free shared types, and every other `baukit-*` crate is a boundary or adapter crate that
logs. Domain code returns errors, and the HTTP or job boundary logs them once.

OB-L9 lives in `@baukit/eslint-config`: `base` sets `no-console` to `error`, `consoleSinkFiles`
(`**/packages/telemetry-*/**`) turns it off for the telemetry packages, and `scripts` leaves it off
for command-line scripts. OB-L11, which wants a runbook for every alert and a use for every metric, lives in `deploy/observability/lint/check-metric-names.py`; see
[`deploy/observability/README.md`](../deploy/observability/README.md).

Adapter paths (OB-L2) are a directory named `adapters`, a file named `adapters.rs`, and the sources
of a crate whose directory ends in `-postgres`. In baukit that is `baukit-suite/src/adapters`. In a
generated product it is `backend/crates/<app>-postgres`. Service paths (OB-L3) are a directory named
`services`, a file named `services.rs`, and the sources of a crate whose directory ends in
`-services`: `baukit-suite/src/services` in baukit and `backend/crates/<app>-services` in a product.
Name new modules after these conventions so the rules see them.

OB-L5 is for periodic work, which stops without anyone noticing. Two kinds of loop that sleep are
not that.

An actor or a session waits on an event source as well as a timer: a task per game that selects
over its command channel and a game tick, or a websocket session with a ping tick. It ends when its
input ends, and a heartbeat per actor would give the metric one series per instance. The rule
exempts a loop that awaits a method named `recv` or containing it (`try_recv`, `recv_many`,
`recv_async`, `recv_timeout`), `.next()`, `.accept()`, `.read(..)`, `.notified()` or
`.join_next()`, either with `.await` or as a `select!` branch (`x = rx.recv() =>`). `.changed()` on
a watch counts too, unless the loop also waits on a watch named `shutdown`, `stop` or `cancel`, which
is a stop signal like `cancelled()`.

A bounded wait ends on its own: a poll inside `timeout(..)` or `timeout_at(..)`, a retry loop that
breaks or returns with a result (`break conn`, `return Ok(body)`, `let x = loop { .. }`), and a
`while` whose condition names a deadline, `Instant::now`, `elapsed`, an attempt or retry counter, or
awaits a state check. A bare `break` or `return`, `return Err(..)` and a return under an `if` that
tests cancellation or shutdown are stop paths, so a loop that only exits through them still fails,
as does a `select!` over two ticks or over a tick and a shutdown token.

A loop that checks a deadline is bounded too, whatever its exits look like. The check is a
condition that names `elapsed()`, `Instant::now()` or a deadline (`deadline`, `POLL_DEADLINE`):
`assert!(started.elapsed() < POLL_DEADLINE)` or `ensure!(Instant::now() < deadline, ..)`, or an
`if` on such a condition with a branch that breaks, returns, bails or panics. A loop that only
records `started.elapsed()` in a histogram or a log line, or warns from an `if` on it, has no
deadline and still fails. `debug_assert!` does not count either, because release builds drop it.
The condition of `assert!` and `ensure!` is the text before the first comma, so `assert!(ok,
"took {:?}", started.elapsed())` does not count. A comma inside the condition itself, as in
`assert!(within(a, b) && started.elapsed() < LIMIT)`, hides the deadline too.

ast-grep cannot see types, so these are text checks on the loop. A method of one of those names on
something that is not a channel or stream exempts the loop, and so does an event await or a
returned value inside a closure in the loop. A call with nested parentheses in its arguments is not
recognized as an event and stays flagged.

Load-test crates (`*-load`, `load`), `xtask`, `tools` and `*-cli` crates pace requests or poll with
sleeps by design and are not service code, so the rule skips them like tests, examples and
`test-support`. Test fakes that stand in for a third-party service (`fake-*`, `*-fake` and `fakes`
directories, such as `infra/fake-fints`) are skipped for the same reason. `baukit check` already
skips `vendor/` for every rule.

A label value that is not a literal or an enum, such as a route template, a configured destination
or a build version, goes through `baukit_telemetry::MetricLabel`. `MetricLabel::fixed` takes a
`&'static str` chosen in code, `MetricLabel::bounded` takes a runtime value whose set configuration,
routing or a protocol bounds, and `.as_label()` hands it to the macro. An id, user input or text
formatted from them never belongs in a label.

`baukit check operability` also checks the other half of OB-L6 when `baukit-check.toml` has an
`[observability]` table: every metric that `sources` emit and that is not in Baukit's catalog must
appear in one of the `metrics` lists (`ob-metric-allowlist`). The `observability` rule already checks
the `metric-prefix`.

## Running

Install the pinned version (`mise install`, or `cargo install ast-grep --locked --version 0.51.1`), then:

```bash
ast-grep scan -c lint/ast-grep/sgconfig.yml rust/crates cli/src typescript/packages templates
ast-grep test -c lint/ast-grep/sgconfig.yml
```

`scan` exits non-zero when it finds an error-level match. Hints print but never fail the run.
`.ts` files are parsed with the TSX grammar (`languageGlobs` in `sgconfig.yml`), so one rule covers both.

## Suppressing one match

Put the ignore comment on the line above the match, and give a reason that names the concrete invariant:

```rust
// ast-grep-ignore: rust-sql-format -- table comes from the closed TABLES list of constants
let sql = format!("DELETE FROM {table} WHERE tenant_id = $1");
```

```ts
// ast-grep-ignore: ts-double-cast -- RN View ref is the DOM element on web (react-native-web)
const el = ref.current as unknown as HTMLElement;
```

Always name the rule id; a bare `// ast-grep-ignore` silences every rule. A suppression without a
reason after `--`, or with a vague one like "false positive", fails review.

## Adding a rule

Add `rules/<id>.yml` and `rule-tests/<id>-test.yml` with valid and invalid cases, then run
`ast-grep test -c lint/ast-grep/sgconfig.yml -U` once to write the snapshots under
`rule-tests/__snapshots__/` and review them. Do not add rules that clippy or typescript-eslint already
cover.

## Products

Products run the copy shipped with their baukit version, so every product checks the same rules.
Point `-c` at that copy and pass the product's source roots:

```bash
ast-grep scan -c <baukit>/lint/ast-grep/sgconfig.yml backend web mobile
```

The rules' `ignores` use `**/` globs, so they work from any root.

# `baukit check`

`baukit check [RULE...] [--root DIR]` enforces the shared rules in baukit and in every product gate.
With no rule it runs all of them. It prints one line per finding (`rule: path[:line]: message`), then a
summary line per rule. Exit code 0 means clean, 1 means findings, 2 means a usage or config error.
Lines marked `note:` never fail the run.

| Rule | Checks |
|---|---|
| `lints` | Every Cargo workspace root (or standalone package) has the baseline from `lint/rust/lints.toml` at the same or a stricter level, a `clippy.toml` next to it that covers `lint/rust/clippy.toml`, and members that set `[lints] workspace = true`. Every `eslint.config.{js,mjs,ts}` imports `@baukit/eslint-config` (baukit's own `typescript/` may import it by relative path). `cargo fuzz` crates are skipped. |
| `file-size` | Rust files stay at or under 1000 lines, TS/TSX files at or under 500. Tests, `*.test.*`, `*.spec.*`, `tests.rs`, `*_tests.rs`, `.d.ts` and generated files are exempt. |
| `portable-paths` | Every tracked or untracked, not ignored path component checks out on Windows and with go-git: no reserved device name (`CON`, `PRN`, `AUX`, `NUL`, `COM1` to `COM9`, `LPT1` to `LPT9`, also with `¹²³`) before the first dot in any case, no trailing space or dot, none of `<>:"\|?*` and no control character. `nul.rs` fails, `null.rs` passes. |
| `suppressions` | Counts each suppression form against its `[suppressions.max]` key (see below). Flags a suppression without its reason, `@ts-ignore`, and every bulk suppression mechanism, including a nested ruff config that selects fewer rules than the root and a gitleaks allowlist with an unscoped pattern regex. Needs `ruff` for `# noqa` in `.py` files. |
| `patterns` | Runs the ast-grep rules above with ast-grep 0.51.1, embedded in the CLI. `error` rules fail; `hint` rules print with `--verbose`. |
| `operability` | Runs the `ob-` ast-grep rules (see "Operability rules" above) the same way, the domain crate `tracing` check (OB-L10), plus the product metric allowlist check from `[observability]`. |
| `agent-docs` | `CLAUDE.md` holds exactly one managed block equal to `lint/agent-rules.md`, and `AGENTS.md` is a symlink to `CLAUDE.md`. Every skill that `CLAUDE.md` names exists in `.claude/skills` and `.agents/skills`, and no link in it and no symlink in the agent folders leaves the repository. |
| `observability` | Dashboards, alerts and recording rules from `[observability]` in `baukit-check.toml`. See below. Without that table it prints a note and passes. |
| `template-files` | Every file in `.baukit/template-files.toml` still has the SHA-256 that `baukit new` recorded. `--update` rewrites the hashes after a deliberate upgrade, drops rows whose file is gone, and adds a row for each file the current template owns for this product (rendered from `baukit.toml`) that the product holds with identical content. A template-owned file with different content is not added and is printed as `template-owned but diverged, not tracked`. Without the manifest it prints a note and passes. |
| `proofs` | A proof breaks the [header grammar](../docs/verification.md#proof-headers), a `Guards:` or `Mutant:` line no longer matches the code, a Kani harness does not call a function it guards (directly or through a helper in the same file), a Verus twin has no equivalence proof, a TLA+ model has no header or an `Omits:` line without a reason or a real function, or Kani harnesses exist and no script or workflow runs `cargo kani`. A product also fails above 8 Kani harnesses, 2 Verus twins, 6 fuzz targets or 2 TLA+ models. |
| `fuzz-lockfile` | In a product whose `baukit.toml` sets `[quality] profile = "strict"` and that has `backend/fuzz/Cargo.toml`, git must not track `backend/fuzz/Cargo.lock`. The gate's fuzz step copies `backend/Cargo.lock` over it, so a committed copy drifts from the backend pins. Other repositories pass. |
| `web-image-inputs` | In a product with `capabilities.web = true` and `web/Dockerfile`, every relative import (`import`, `export ... from`, `import type`, dynamic `import()`, `new URL(..., import.meta.url)`) in TypeScript and JavaScript files under `web/` that `pnpm build` reads must stay inside `web/` or inside the web image inputs (`limits.json`, `tests/fixtures/resource-budget-measurements-v1.json`, `[web.image] extra_inputs`, and `openapi.consumers` with sign-in). Reads TypeScript and JavaScript only; does not see CSS or files read at run time through `node:fs`. |
| `job-write-fence` | A backend under `backend/crates/` that opens writes with `begin_fenced_write` and has its own `JobHandler` also calls `SystemWrites::new` or `with_system_writes`. Otherwise each such write of a job fails at run time with `NoWriteFence`. One call anywhere in the backend is enough, so the check does not see a second worker without it. |
| `login-theme` | Every text of a Keycloak login theme that builds on `keycloak.v2` has a contrast of 4.5:1 or more in light and in dark. A color that the check cannot work out fails. The [CLI guide](../docs/guide/cli.md#login-theme) lists the texts. |
| `test-programs` | Prints a note for a crate with more than ten integration test programs: `[[test]]` targets, plus `tests/*.rs` and `tests/*/main.rs` when Cargo discovers them. Each one links the crate and its dependencies again. Declare the files as modules of one `tests/main.rs`. A note does not fail the check. Fails on a `.rs` file under a crate's `tests/`, or under the `tests/` directory a `[[test]]` path points into, that Cargo never compiles: it is no target, and no `mod`, `#[path]` or `include!` in compiled code of the repository names it. A `mod` behind any `#[cfg]` counts. A file directly under `tests/` needs the `mod` line only when Cargo does not discover it, as with `autotests = false`; a file further down always needs it. The check skips a crate inside `tests/`, and a folder without compiled files that the code names as a path, such as `compile_fail("tests/ui/*.rs")`, `include_str!("samples/a.rs")` or `.join("fixtures")`. Fails in the same way on a `.rs` file under a crate's `src/` that no target reaches. There it accepts a file that `include_str!` or `include_bytes!` names, and one that a string in the build script names, such as `"src/schema.rs"`, or `"src/queries"` for a folder without compiled files. A generated file needs a `mod` or an `include!` like any other. Fails on a test program that implements the generated `ApiPorts` trait more than once, because the compiler checks every route again for each port set. `[test-programs.port-sets]` accepts one with a reason. |
| `security` | In non-test Rust code, every `axum::serve(` call passes `into_make_service_with_connect_info`, so the IP rate limiter sees the client address. In a crate whose directory ends in `-bin`, every `.merge(x)` wraps `x` in `rate_limited(`, `protect_routes(` or `baukit_ratelimit::layers(`, or calls a function of the same file whose tail expression is one of those calls. A route added after that call, as in `rate_limited(x, limits).route(..)`, fails. The [CLI guide](../docs/guide/cli.md) lists the accepted forms. The Rust checks skip `tests.rs`, `*_tests.rs`, files under `tests`, `benches`, `examples`, `e2e` and `baukit-test` directories or a directory ending in `-test-support`, and everything after the first `#[cfg(test)]`. In YAML, `opsService.type` must be `ClusterIP`. In YAML and TOML, a CORS origin is a string under a key that, lowercased with non-alphanumerics dropped, contains `allowedorigin`, `corsorigin` or `apiorigin`. A bare `origin` key is not one. YAML files with a top-level `openapi`, `swagger` or `$schema` key are not checked for origins. A value can hold a JSON array or a comma-separated list, and the rule judges each element. `${VAR:-default}` resolves to its default. A value that is only `${VAR}` or `${VAR:?message}` is skipped, and inside a longer value such a reference resolves to nothing. An origin must not be `null` anywhere. It must start with `https://` unless the file path contains `local`. `http://` on `localhost`, `127.0.0.1` or `[::1]`, with or without a port, also passes in `compose*` and `docker-compose*` YAML files, under `.github/workflows/` and under an `e2e` directory. The rule also checks [manifests, image builds and access probes](../docs/guide/security.md#secrets-tokens-and-database-urls-in-manifests). |

`target/`, `node_modules/`, `vendor/`, `.generated-fixture/` and `.git/` are never scanned.

## `baukit-check.toml`

Optional, at the checked root. Limits may only go down; a higher file size limit is a config error.
[Settings of `baukit check`](../docs/guide/check-settings.md) lists every key with its default.

```toml
[file_size]
rust-max-lines = 1000
ts-max-lines = 500

# Files already over the limit, with their current line count.
[file_size.allowlist]
"src/legacy.rs" = 1240

[suppressions.max]
rust-allow = 3
rust-expect = 12
eslint-disable = 0
ast-grep-ignore = 1
ts-expect-error = 0
ts-ignore = 0
prettier-ignore = 0
noqa = 0
type-ignore = 0
nosec = 0
shellcheck-disable = 0
nolint = 0

# Top-level deploy/values.yaml keys that feed another chart, not baukit-app.
[policy]
sibling-values = ["suite"]
# Namespaces of the deploy/gitops overlays that are no tenants. `baukit policy check` runs no tenant
# policy there and prints a note for each.
non-tenant-namespaces = ["devices"]

# The longest product doc `baukit check docs` accepts, in lines. Above 400 it needs the reason.
[docs]
max-lines = 600
max-lines-reason = "The API reference is one long page."

# Accepted `baukit check docs` findings. Each one needs a reason.
[[docs.waivers]]
path = "docs/api/events.md"
kind = "unindexed"
reason = "Read by the event schema generator, not by people."
```

Each key and the reason its form needs:

| Key | Form | Reason |
|---|---|---|
| `rust-allow` | `#[allow(...)]` | `reason = "..."`; prefer `#[expect]` |
| `rust-expect` | `#[expect(...)]` | `reason = "..."` (rustc enforces it) |
| `eslint-disable` | `eslint-disable*` comments | ` -- reason` |
| `ast-grep-ignore` | `ast-grep-ignore: rule` | ` -- reason` |
| `ts-expect-error` | `// @ts-expect-error` | ` -- reason` |
| `ts-ignore` | `// @ts-ignore` | always a finding; use `@ts-expect-error -- reason` |
| `prettier-ignore` | `// prettier-ignore`, and `<!-- prettier-ignore -->` or `<!-- prettier-ignore-start -->` in `.md`, `.mdx`, `.html`, `.vue`, `.svelte` (outside Markdown code fences) | a comment on the line above (prettier needs the directive alone) |
| `noqa` | `# noqa` | codes and a reason: `# noqa: S311 -- reason` |
| `type-ignore` | `# type: ignore` | codes and a trailing comment: `# type: ignore[attr-defined]  # reason` (mypy's grammar has no ` -- `) |
| `nosec` | Python `# nosec`, Go `// #nosec` | ` -- reason` |
| `shellcheck-disable` | `# shellcheck disable=` in `*.sh`, `*.bash` and extensionless files whose `#!` names sh, bash, zsh or dash | `# reason` after the directive, or a comment on the line above |
| `nolint` | Go `//nolint` | linters and a reason: `//nolint:errcheck // reason` |

Bulk suppression has no budget; each one is a finding. That covers `eslint-suppressions.json`, the eslint
`--suppress-all`, `--suppress-rule`, `--prune-suppressions` and `--suppressions-location` flags in a
`package.json` (and the file the last one names), clippy `-A`, `--allow` or `--cap-lints` after `clippy` or
in `RUSTFLAGS` in gate scripts (`*.sh`, `*.yml`, `Makefile`, `justfile`, extensionless shell scripts), a lint set to `allow` in a Cargo
`[lints]` or `[workspace.lints]` table, and `-A`, `--allow` or `--cap-lints` in `.cargo/config.toml`.

golangci configs (`.golangci.yml`, `.yaml`, `.toml`) may not set `disable-all: true` or
`linters.default: none`, list `linters.disable` entries, set `issues.new` or `new-from-*`, or use
`exclude`, `exclude-rules`, `exclude-files`, `skip-files`, or the v2 `exclusions.rules` and
`exclusions.presets`. `exclude-dirs`, `skip-dirs` and `exclusions.paths` may name only generated, build
or dependency output.

eslint configs (`eslint.config.*`) outside `@baukit/eslint-config` may not set a rule to `off`, `warn`, `0`
or `1`, or `reportUnusedDisableDirectives` below error. `ignores`, `ignorePatterns` and `.eslintignore`
may name only generated, build or dependency output: `dist`, `build`, `coverage`, `out`, `node_modules`,
`vendor`, `target`, `generated`, `.expo`, `.qa`, `.turbo`, `.next`, `.nuxt`, `.output`, `.svelte-kit` and
`storybook-static`.

Nested ruff configs (`ruff.toml`, `.ruff.toml`, or a `pyproject.toml` with `[tool.ruff]`, whichever ruff reads
for that directory) may not select fewer rules than the config at the root. A nested config replaces the root
unless it sets `extend`, so `select = ["F", "E9"]` below a root that selects `E`, `F` and `S` is a finding that
lists the dropped selectors. A nested `ignore` or `extend-ignore` entry that overlaps a root-selected rule the
root does not ignore is a finding too. `extend` the root and use `per-file-ignores` for exceptions. Without a
root ruff config there is nothing to compare and the check passes.

`.gitleaks.toml` allowlists (`[[allowlists]]`, the legacy `[allowlist]`, and the ones under `[[rules]]`) may not
carry a `regexes` entry that is anything but an exact value, `^value$` with every metacharacter escaped, unless
the same entry has a non-empty `paths` or `commits`. A pattern such as `^[a-z_]+$` or `EXPO_PUBLIC_KEY` without
a scope hides matches everywhere in the repository.

Fix the findings instead.

An unused `# noqa` is a `suppressions` finding with its file and line, and it does not count against the
budget. `baukit check suppressions` runs `ruff check --extend-select RUF100` with the project's own config
when a `.py` or `.pyi` file has a `# noqa`. `--extend-select` overrides `select`, `ignore` and `extend-ignore`
but not `per-file-ignores`, so an entry there that ignores `RUF100` is a finding too. Remove dead comments with
`ruff check --extend-select RUF100 --fix`. The run needs `ruff` on `PATH` and fails when it is missing. In the
baukit checkout `templates/` is skipped for this check, because the generated fixture lints it with the
template's own ruff config; its `# noqa` comments still count against the budget.

The allowlist and the maxima only shrink. A listed file that grows, drops under the limit, or no longer
exists is a finding, and so is a suppression count above its max. A missing max counts as 0. When a count
falls below its max the run prints `lower max to N`; `baukit check suppressions --update` writes the lower
values.

## Fixes

- `baukit check agent-docs --fix` writes or replaces the managed block (appending it when missing) and
  creates the `AGENTS.md` symlink. It refuses when `AGENTS.md` is a regular file that differs from
  `CLAUDE.md`.
- `baukit check suppressions --update` lowers `[suppressions.max]`; it never raises a value.

The Rust baseline lives in `lint/rust/`, the agent rules in `lint/agent-rules.md`. Both are compiled into
the CLI, so a product checks against the rules of the baukit version it pins.

## `observability`

```toml
[observability]
dashboards = ["deploy/observability/dashboards"]   # files, or directories of *.json
rules = ["deploy/observability/alerts"]             # files, or directories of *.yml and *.yaml
sources = ["backend"]                               # Rust files that emit metrics
metrics = ["deploy/observability/product-metrics.txt"]  # check-metric-names.py --allowlist format
datasource-uids = ["prometheus"]                    # fixed uids allowed besides datasource variables
metric-prefix = "shop_"                             # optional
```

The rule runs the expression checks of `deploy/observability/lint/check-metric-names.py` on every
dashboard `expr` and every rule `expr:`: no `http_requests_duration_seconds`, no `service_name` in
Loki selectors, no status classes like `"5xx"`, `job_kind` instead of `job` on worker metrics, and
every referenced metric must exist. A metric exists when it is in Baukit's catalog, a recording rule,
a `metrics` list, or a `counter!`, `gauge!` or `histogram!` call (or its `describe_` form) under
`sources`. The Python script stays the source of truth for Baukit's CI;
`cli/tests/check_observability.rs` runs both on the same fixtures and on `deploy/observability`.
LogQL pipeline stages (`json`, `logfmt`, `pattern`, `regexp`, `line_format`, `label_format`,
`unwrap` and label filters after a parser) never count as metrics.
`fixtures/observability/metric-references.json` holds the expressions both sides must read alike.

Each `[[observability.packs]]` entry is checked on its own, with its own `metrics` lists, so names
allowed in one pack never leak into another. `catalog = false` drops Baukit's catalog and leaves only
the pack's lists, `up` and its recording rules, the same as `check-metric-names.py --no-catalog`.
Baukit's platform pack uses it:

```toml
[[observability.packs]]
rules = ["deploy/observability-platform/alerts"]
metrics = ["deploy/observability-platform/metrics.txt"]
catalog = false
```

On top of that it checks what the product linters checked:

- counters end in `_total`, gauges and histograms don't, and product
  metrics start with `metric-prefix` when it is set;
- a dashboard or an alert uses every metric that `sources` emit (OB-L13). A recording rule counts only
  when a dashboard or an alert uses its result, and the files of every pack count. Add a panel or an
  alert, or delete the metric; there is no exemption list;
- a metric name is a string literal or a string constant defined in `sources`. Any other name is a
  finding, because the rule cannot tell which metric it is;
- a dashboard, a rule and a `metrics` list use an emitted product histogram as a histogram only when a
  `.histogram_buckets(name, ..)` call in `sources` gives it buckets. Without one Prometheus gets a
  summary, so a query on `_bucket` and a `histogram` marker are findings. `_sum` and `_count` pass;
- every dashboard `datasource` names a datasource variable declared in `templating` or `__inputs`,
  a uid from `datasource-uids`, or a Grafana built-in;
- a recording rule does not reuse the name of an emitted metric.

Without `sources` the rule reads every Rust file of the repository except tests, benches and examples. A
repository that emits metrics without an `[observability]` table fails. Baukit runs the rule on its own
crates, so products do not chart the metrics those emit.

`promtool check rules` and `promtool test rules` still run in the product gate; they need Docker.

