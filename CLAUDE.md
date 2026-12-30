# CLAUDE.md

Guidance for coding agents working in this repository.

## Project

**baukit** (from German *Baukasten*, a modular construction kit) is a
private-first application foundation: shared runtime, configuration, HTTP,
operations, telemetry, testing, and frontend contracts reused across
independently buildable Rust-backed products. It is a library/toolkit repo —
not a framework and not a product monorepo. Keep crates small, composable, and
free of product-specific logic.

## Layout

```text
rust/crates/        baukit-archive-s3, -audit, -auth, -config, -core, -credential-vault, -data-subject, -egress, -erasure,
                    -events, -flags, -http, -integrations, -jobs, -mcp, -openapi, -ops, -push, -ratelimit,
                    -resilience, -runtime, -sim, -suite, -sync, -telemetry, -test, -trace
rust/fuzz           cargo-fuzz targets for decoders of untrusted bytes
rust/verus          Verus proofs on twins of production kernels
typescript/packages/ a11y-core, analytics-core, analytics-posthog-{web,native},
                    api-runtime, async, auth-{native,node,web}, csp,
                    data-contracts{,-dexie,-expo-sqlite}, eslint-config, events, flags-core,
                    integrations-client, localization-core, navigation,
                    notifications-{core,expo}, preferences-core,
                    purchases-{core,revenuecat}, pwa-web, suite-client,
                    sync-client, telemetry-{web,native}, trace-validation, type-guards, ui-tokens
cli/                `baukit` CLI (scaffolds products from templates/)
templates/          project templates consumed by the CLI
deploy/             Helm chart, observability (dashboards, alerts, recording rules),
                    media-grants (njs edge verifier)
deploy/platform     local k3d platform (make platform-up)
deploy/observability-platform  Helm chart with alerts and dashboards for platform services
models/             TLA+ models checked by models/check.sh
fixtures/           shared cross-language test vectors
agent-skills/       installable agent skills (make install-skills TARGET=<dir>)
examples/           runnable examples
docs/guide/         user guide; start at docs/guide/README.md
```

Three separate workspaces: `rust/`, `cli/` (Rust), and `typescript/`
(corepack-pinned pnpm + Turborepo, Node version from `typescript/.nvmrc`).
Always pass the right `--manifest-path` / `--dir`; there is no root workspace.

## Verification — mirror CI before finishing

CI (`.github/workflows/ci.yml`) is strict and the pipeline must stay green.
Before declaring any task done, run the same checks CI runs, locally.

`sh scripts/ci-gate.sh` (or `make ci-gate`) runs every CI job's checks in parallel lanes,
and each CI job calls one of its steps with `scripts/ci-gate.sh --step NAME`.
`--step` neither reads nor stores the result cache. To rerun a failed step locally, use
`--only NAME[,NAME...]`: it runs the named steps and the steps they list as `after` through the
gate, with its locks, timings and cache, so the pass counts for the next full or affected run.
The gate exits with status 2 before the first step when `node` or `corepack` is not the version in `mise.toml`, so
start it with `mise exec -- sh scripts/ci-gate.sh`; `--step` and `--plan` skip that check.
`--list-steps` prints the step table, `--affected BASE` runs only the lanes that
`scripts/ci-gate.toml` maps to changed paths, and `--plan` prints the selection
without running it. Timings (`timings.txt`, `timings.json`), lane logs and host pressure samples
(`host.log`) land in `.ci-gate/`; per-test reports land in `.ci-gate/tests/<step>/`.
`python3 scripts/gate-report.py .ci-gate [OTHER_DIR...]` prints the slowest tests, the slowest
steps and the waits. Set `BAUKIT_GATE_REQUESTED_AT` (epoch seconds) in a wrapper that waits for a
slot or lock before the gate starts, and `timings.json` records that wait as `pre_gate_wait_s`.
A glob in `[quality.affected]` that lies inside a shared path wins over it, so `scripts/fuzz.sh`
selects only fuzz while an unmapped script still runs the full gate. A file matching `[quality]
docs_only` selects only the fast lane; keep markdown that a step reads (rustdoc, prettier,
version coherence, Helm packaging) off that list.
The gate has two tiers. The default full tier, run before a merge, leaves out the
`[quality.tiers] release_only` steps of `scripts/ci-gate.toml`: platform-e2e, platform-e2e-nodes,
trace-suite-link, trace-web, trace-platform, native-android,
expo-device, apk-bundle, platform-images (the trivy scan), kani, verus and fuzz. It runs
one of them only when a path changed since the merge base with `origin/main` selects it through
`[quality.affected]`, when a change forces the full gate, or when there is no merge base. So a
change under deploy/, the Android paths or the proof code already brings in its steps. The
`release_run_only` step platform-e2e-nodes is the exception: only `--tier release`, `--only` and
`--step` run it.
`--tier release` runs every step. Run it before a tag; passes from the result cache count, so after
a green full run on the same commit it runs only what full skipped. `--plan` prints the tier and
each skipped step with the reason. Hosted CI runs its jobs as before on pushes and pull requests, and
a nightly scheduled `ci.yml` run on main is the release tier: platform-e2e and the Android jobs run
whatever changed.
`python3 scripts/gate-selection-history.py --since DATE` replays the selection over the merges to
main since DATE and prints how many ran the full gate and why.

On a clean tree the gate skips a step that already passed on the same inputs and
prints `cached (passed at <sha>, <age>)`. A cached step passed for the same tracked
files `--affected` would send to it, the same gate scripts (their `*.test.py` don't count) and settings, the same
`BAUKIT_*` run settings and the same host tool versions (`[quality.cache.probes]` in
`scripts/ci-gate.toml`: rustc and cargo for the stable and MSRV toolchains,
node, corepack, Docker, the Android SDK). A pass in an affected run
counts for a full run on the same inputs. Steps that narrow their work in an affected run
(`rust-tests`, `kani`, `proof-mutants`) also key on the mode, base and packages. Passes do
not expire. `cargo-deny`, `osv`, `secret-scan`, `platform-images`, `migrations`,
`ts-duplicates`, `mutants` and `ts-mutants` never come from the cache (`[quality.cache] never`). The run ends with
the number of cached steps and writes `.ci-gate/cache-stats.json`. A wrong cached pass
is a bug in the key: fix the key. Hosted CI sets `CI`, which turns the cache off, so
every push still gets an uncached run.

`make ci` covers most of it (fmt, clippy `-D warnings`, tests, and cargo check
for `rust/` and `cli/`, plus pnpm build/format/lint/test/check for
`typescript/`, the `scripts/` tests, and both media-grant vector suites; the
njs suite needs Docker). CI additionally runs these — execute the ones relevant to your
change:

| CI job | Run locally |
|---|---|
| Release version coherence | `scripts/check-version-coherence.py` (always after touching any version) |
| Cargo deny | `cargo deny --manifest-path rust/Cargo.toml --config rust/deny.toml check advisories licenses` (after dependency changes) |
| MSRV (Rust 1.95) | `cargo +1.95 check --manifest-path rust/Cargo.toml --workspace --all-targets` (after using new language/std features) |
| Observability metric names | `python3 deploy/observability/lint/check-metric-names.py` (after touching deploy/observability or metric names) |
| Platform validation | `scripts/ci-gate.sh --step NAME` for `platform-validate`, `kyverno-policies`, `platform-images`, `observability-tests` and `observability-rules` (after touching deploy/; each step installs its pinned tools from `deploy/tools.toml` into `.tools/`) |
| Release tier | `sh scripts/ci-gate.sh --tier release` (before a tag; adds the release-only steps a full run skipped) |
| Platform e2e | `make platform-e2e` (after touching deploy/platform, deploy/chart or deploy/observability*; CI runs it when a changed path matches a `scripts/ci-gate.toml` shared path; needs Docker, with `BAUKIT_HEAVY_SLOT_DIR` set, leases a `docker-heavy` slot there, then takes a flock lock under `$XDG_CACHE_HOME/baukit`) |
| Platform e2e on three nodes | `make platform-e2e-nodes` (after touching NetworkPolicies, admission webhooks or PostgreSQL failover; same needs as `make platform-e2e`, with its own cluster name and lock) |
| Trace scenarios and their reverts | `mise exec -- sh scripts/ci-gate.sh --only trace-suite-link,trace-web,trace-platform` (after touching `scripts/trace-e2e.sh`, the models, the web e2e templates or the code they trace in baukit-jobs, -auth, -suite, -erasure or -sync; needs Docker; each step runs one lane) |
| Dexie real-browser conformance | `make ts-browser-test` |
| Keycloak theme and device sign-in in a browser | `mise exec -- sh scripts/ci-gate.sh --step keycloak-browser` (after touching the Keycloak theme, its scripts or `auth-node`; needs Docker) |
| Generated mobile Android compile | `make native-android-gate` (after touching mobile templates, CLI generation, or their native dependencies) |
| Changed package in the release APK | `make apk-bundle-gate` (after touching the mobile template's `scripts/qa/build-android.sh`; builds the release APK of a generated app twice, needs no emulator) |
| Expo SQLite, Hermes vectors, and expo-notifications on Android | `make expo-device-conformance` (after touching data contracts, the Expo SQLite adapter, localization-core, the notifications packages, their fixtures, or `scripts/expo-android-conformance.sh`) |
| Generated fixture | see below (after touching cli/, templates/, or public APIs the templates use) |

Docker is available locally — never skip Docker-gated (`#[ignore]`) tests; run
`cargo test --manifest-path rust/Cargo.toml -- --include-ignored` when your
change touches anything they cover.

The gate's `rust-clippy` step lints `rust/` twice, with default features and with `--all-features`.
Code behind `cfg(not(feature = ...))`, such as the no-op side of `trace-validation`, compiles only in
the first run. `make lint` and the release workflow call the same step.

The gate's `rust-tests` step runs `scripts/rust-tests.sh`: cargo-nextest (pinned in `mise.toml`,
installed by CI at the same version) with every ignored test and every crate feature except
`trace-validation`, then the doctests. Plain `cargo test` skips tests behind a feature without a
message, so pass the crate's features when you run one of them. The script starts
one PostgreSQL server, exports it as `BAUKIT_TEST_POSTGRES_SERVER_URL`, and removes it when the run
ends, also on failure or interrupt. Each `baukit-test` PostgreSQL fixture then gets its own database
on that server. A fixture that pauses, stops or networks its server, or creates roles, calls
`with_own_container()` and says why. Without the variable, as under plain `cargo test`, every fixture
starts its own container.

On a new Linux workstation, run `make ts-browser-deps` once to install the
Playwright browsers and their OS packages. `make ts-browser-test` installs only
the browser binaries, so routine checks do not run the system package manager.
It runs each browser suite through `scripts/with-loopback-network.sh`, which gives
the Vite server and browsers a private network namespace without a way out, where
a request to an outside address fails at once and a browser still counts as online. A
Docker network created or removed by another gate on the host otherwise fires
Chromium's network-change handling and aborts module requests, so a tester
iframe never reports ready. The script needs unprivileged user namespaces and
the veth interface type, which Docker needs too.

### Golden snapshot trees

`cli/tests/snapshots/*.tree` pins a SHA-256 per generated file, and
`*.bodies` next to it stores every text file under 4 KiB. Any template or
generator change makes those tests fail with the changed paths and a line diff
for each stored body. `bless_snapshots` prints the same report while it
rewrites them. Read it and confirm every changed path is one you meant to touch:

```bash
cargo run --manifest-path cli/Cargo.toml --example bless_snapshots
git diff --stat cli/tests/snapshots/
```

Other snapshots use insta (`cli/tests/snapshots/output/`, `tests/snapshots/` in
`rust/crates`). The gate runs them with `INSTA_UPDATE=no`, so a missing or
changed snapshot fails, and a whole-workspace `rust-tests` or `cli-tests` run
fails on a `.snap` file no test read. Review changes with `cargo insta review`
(cargo-insta is pinned in `mise.toml`), never by accepting them unread.

### Generated-fixture check

`make generated-fixture-gate` runs all fixture flavors from CI: backend, web,
mobile, mobile-pwa, mobile-pwa-auth, mobile-pwa-clerk, mobile-pwa-workos, combined, mcp, auth, clerk,
workos, platform-standalone and platform. `make platform-fixture-gate` checks standalone and OIDC platform
backends with web clients, including signed-event PostgreSQL tests and the daily
worker purge. Use `FIXTURE_FLAVORS="backend platform"` with the full target for a
subset.

The backend, web and mobile flavors generate the same `backend/`, `web/` and `mobile/` trees as
combined, so they run lint, fmt, clippy, typecheck and build but leave the test suites to
combined (mobile still runs `privacy-manifest.test.ts`, whose manifest differs). The other backend
flavors run their tests with cargo-nextest and every ignored test, against one PostgreSQL server
per fixture-gate run (named after `BAUKIT_FIXTURE_BUILD_NAME`), removed on exit or interrupt. The auth flavor
adds `--worker` and ends with `scripts/mcp-remote-smoke.py`, which calls MCP over HTTP with a real
Keycloak token. It also builds its backend images and starts the API image until `/readyz` answers,
in a branch of its own beside the other checks. With those images `scripts/backend-profile-smoke.py` starts the
`backend` profile of `compose.yaml` with its defaults and deletes an account. `make mcp-fixture-gate` runs only that flavor.

The mobile-pwa-clerk and mobile-pwa-workos flavors have no separate web app, so the phone app's web
export signs in with the vendor's SDK. They run the mobile checks, scan the web export for local
sign-in code and serve it to Chromium under its own `csp.txt`. `scripts/mobile-pwa/vendor-sign-in.mjs`
opens a link signed out, signs in and expects the page of the link. It answers for the vendor itself,
so it needs no account, and an error in the browser console fails the run. The clerk and workos
flavors export and scan the native bundles.

The mobile-pwa-auth flavor serves the web export of the phone app to Chromium and WebKit with
`scripts/mobile-pwa-local-data.mjs`. Its cases switch and delete accounts in several tabs, measure the
tap areas (`tap-areas`) and scan the sign-in page, every signed-in page and an open dialog with axe,
with the navigation bar and the rail, in the dark and the light scheme (`axe-scan`). A WCAG A or AA
violation fails the run, and so does text whose contrast axe cannot measure. `--case NAME` runs one of them.

The fixture scripts regenerate each product from scratch on every run, into
`.generated-fixture/flavors/<flavor>`, `affected` and `native-android`.
The generated backends of one lane share a cargo build dir under
`.generated-fixture/target/` (`fixture-1`, `fixture-2`, `fixture-3`, `affected`,
`flavors` for `make generated-fixture-gate`). The three fixture lanes take flavors from one
queue per gate run, longest first, under `.generated-fixture/queue/`, so each flavor runs once in
whichever lane is free. `--step fixture-N` on its own runs every flavor. It outlives the run so later runs reuse the
compiled dependencies. Cargo locks a build dir for a whole build, so parallel lanes keep
separate ones. The scripts clear a build dir when `rustc -vV` or `rust/Cargo.lock` changes. To reclaim the space, delete
`.generated-fixture/`. In the gate, the fixture lanes start after the
`fixture-ts-packages` and `fixture-cli` steps, not after `ts-check`. `fixture-cli` builds the CLI
once in the cli lane, and the lanes skip that build when it ran in the same gate run.

Within a flavor, the backend, web and mobile checks run as three parallel branches once the product
is generated and linted. They split the lane's `BAUKIT_GATE_WORKERS` grant: the backend takes half,
rounded up, for nextest threads and cargo jobs, and the web and mobile branches share the rest as
Vitest, Playwright, Jest and `expo export` workers. Each branch prints its lines live with a
`[backend]`, `[web]` or `[mobile]` prefix and keeps them in `.generated-fixture/flavors/<flavor>/<branch>.log`.
A failing command prints the branch, the command and its call sites; the flavor waits for every
branch and then fails. `baukit-format` runs before the branches, right after the install of the
web client, or of the mobile client without one. It runs again after them, because a branch can write
tracked files. `baukit-lint-audit`, the web-session stack and the MCP smoke test need several branches,
so they run after all of them.

CI scaffolds a product with the CLI and verifies the output builds clean. If
you changed `cli/`, `templates/`, or a public API that generated code consumes:

```bash
export CI=true CARGO_BUILD_JOBS=6 VITEST_MAX_WORKERS=4
fixture_name=long-product-name-fixture
cargo build --manifest-path cli/Cargo.toml --bin baukit
cli/target/debug/baukit new "$fixture_name" --backend --mobile --web --mcp --auth oidc --dir .generated-fixture --baukit-path rust
cargo fmt --manifest-path ".generated-fixture/$fixture_name/backend/Cargo.toml" --all --check
cargo clippy --manifest-path ".generated-fixture/$fixture_name/backend/Cargo.toml" --all-targets -- -D warnings
cargo test --manifest-path ".generated-fixture/$fixture_name/backend/Cargo.toml" -- --include-ignored
cargo test --manifest-path ".generated-fixture/$fixture_name/backend/Cargo.toml" -p "$fixture_name-bin" --test integration openapi_drift
# web:    cd ".generated-fixture/$fixture_name/web" && corepack pnpm install && corepack pnpm build && corepack pnpm lint && corepack pnpm test && corepack pnpm run test:coverage
# mobile: cd ".generated-fixture/$fixture_name/mobile" && corepack pnpm install && corepack pnpm run typecheck && corepack pnpm lint && corepack pnpm run test:coverage
# MCP:    `make mcp-fixture-gate` generates this fixture with `--worker`, checks
#         the backend, web and mobile, runs tool_drift, and calls MCP over HTTP
#         with a real Keycloak token.
```

(For web/mobile flavors, first build the local TS deps:
`corepack pnpm --dir typescript install --frozen-lockfile && scripts/build-fixture-ts-packages.sh`.)

<!-- baukit:agent-rules:start -->
## Shared agent rules (baukit)

`baukit check agent-docs` keeps this block identical to `lint/agent-rules.md` in baukit.
Edit it there, not here.

### Done means the gate passed

- Run the repo gate before you call a task done. Rust tests run with `-- --include-ignored`, so the
  Docker-gated tests run too. A red gate is never "unrelated" until you have read the failure.
- `baukit check` must pass. Every rule it enforces is listed below.
- You may waive a `baukit check` finding when you can show that it is false. Write the reason into the waiver
  and name the waiver in your final message. A lower level, an excluded path or a higher limit needs a yes
  from a person.

### The baukit checkout

- Skills write `<baukit>` for the checkout of the product's baukit version. It is
  `${XDG_CACHE_HOME:-$HOME/.cache}/baukit/checkouts/v<template_version>`, with `template_version` from
  `baukit.toml`. The strict gate clones it. If it is missing, run
  `git clone --branch v<template_version> --depth 1 https://github.com/PatrickKoss/baukit.git <baukit>`.
- With `source = "path"` under `[dependencies.baukit]`, `<baukit>` is the parent of `path`. In the baukit
  repository it is the repository root. Read it, never edit it.

### Code

- Production code does not panic. `unwrap`, `expect`, `panic!`, indexing and lossy `as` casts are lint
  errors outside tests. Propagate the error or encode the invariant in the type (`let ... else`, `get`,
  `try_from`). `unwrap_or_default` or `.ok()` on a failure that is a bug is not a fix.
- Suppressions carry a reason that names the invariant. Use `#[expect(lint, reason = "...")]`, not
  `#[allow]`. Comment forms (`eslint-disable`, `ast-grep-ignore`, `@ts-expect-error`, `# noqa: CODE`,
  `# nosec`) need `-- reason`, `//nolint:linter` needs `// reason`; `@ts-ignore` is forbidden. The counts in `baukit-check.toml` only go down.
- No bulk suppression: no `eslint-suppressions.json` or `--suppress-all`, no clippy `-A`/`--cap-lints`
  in gate scripts, no lint set to `allow` in `[lints]` or `.cargo/config.toml` rustflags, no eslint rule
  set to `off`/`warn` outside `@baukit/eslint-config`, no golangci `disable`/`exclude` settings.
  Only the mutated builds of `make mutants` cap lints (`cap_lints` in `backend/.cargo/mutants.toml`),
  because a mutated body leaves unused variables, and a denied warning would keep the tests from running.
- No file grows past 1000 lines (Rust) or 500 lines (TS). Allowlisted files may not grow at all: split them.
- Domain logic stays free of frameworks. I/O sits behind a port with an adapter, and services orchestrate.
- TypeScript parses untrusted data with guards (`@baukit/type-guards`), never `as unknown as T`.
- TypeScript keeps every failure. Load data with `useAsyncData`, run actions with `useAsyncAction`, and name
  why a failure does not matter with `ignoreFailure` (`@baukit/async`). An empty `catch` is a lint error.
- Errors that callers tell apart are a `CodedError`. Users read a translated text, never `error.message`.
- Days come from `@baukit/localization-core`, never from the first 10 characters of a timestamp.

### Ownership and dispatch

- Signatures borrow unless the function stores or consumes the value: `&str`, `&[T]`, `&Path`, not
  `String`, `Vec<T>`, `PathBuf`. Return `Cow<'_, str>` when only some paths allocate.
- A parameter that takes any implementation is `impl Trait` or a generic `T: Trait`, never `&dyn Trait`.
- Services are generic over their ports, with bounds on the impl blocks. A type alias names each assembled
  service, and a trait with associated types bundles many ports (`SuitePorts` in baukit-suite).
- A test program builds the router with one test port set, and a swapped fake is an enum variant.
- Port methods return `impl Future<Output = T> + Send`. No `#[async_trait]`, no `Pin<Box<dyn Future>>`.
- A runtime choice between known implementations is an enum that implements the port by matching
  (`ProviderVerifier`, `SharedRateLimitStore`, `SelectedPolicy`, `EitherHandler`), not `Arc<dyn Port>`.
- Type erasure is only for heterogeneous collections: an object-safe `Dyn*` trait with a blanket impl,
  stored as `Box<dyn Dyn*>` or `Arc<dyn Dyn*>` (`DynReadinessCheck` in baukit-ops). Boxed futures live only there.
- Write `x.clone()` or `Arc::clone(&x)`, never `Clone::clone(&x)`. No `Rc<RefCell<_>>`: give the value one owner.

### Security

- SQL on tenant data puts the owner in the WHERE: `WHERE owner_id = $1 AND id = $2`. Loading by id and
  comparing the owner in Rust is a finding. Every route that takes an id gets a test where a second
  principal is denied.
- Every route sits inside the rate limiter, including unauthenticated callbacks, webhooks and
  `/platform/*` routes merged late.
- Outbound HTTP goes through `baukit-egress`. Do not build a raw `reqwest::Client`.
- Types holding secrets never derive `Debug`. Use `secrecy` or a redacting impl. Never log a token.
- Browser code never writes a token to `localStorage`, `sessionStorage`, IndexedDB or caches.
- New dependencies must pass `cargo deny` and `osv-scanner`. Actions are pinned by commit SHA.
- `docs/threat-model.md` lists every trust boundary. When you add a boundary (route, webhook, integration,
  queue, file upload), update it with the `baukit-threat-model` skill and test the controls with
  `baukit-security-testing`.
<!-- baukit:agent-rules:end -->

## Conventions

- Rust: rustfmt + clippy clean (`-D warnings`) in `rust/`, `cli/`, **and all
  generated fixture output** — template code is linted like committed code.
- TypeScript: strict, prettier `format:check`, eslint, vitest via Turborepo;
  use `corepack pnpm`, never a globally installed pnpm.
- Versions must stay coherent across crates, packages, templates, and the
  chart — `scripts/check-version-coherence.py` is the arbiter.
- Metric names must pass `deploy/observability/lint/check-metric-names.py`;
  dashboards/alerts/recording rules reference those names, keep them in sync.
- Templates in `templates/` generate downstream products: any template change
  must keep the generated fixture green in all CI flavors
  (backend, web, mobile, mobile-pwa, mobile-pwa-auth, mobile-pwa-clerk, mobile-pwa-workos, combined,
  mcp, auth, clerk, workos, platform-standalone, platform).
