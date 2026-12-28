# Agent guide

This repository is a Baukit product generated with the `{{ "strict" if context.quality_strict else "standard" }}` quality profile. `baukit.toml` records the enabled capabilities and quality settings.

## Commands

Run commands from the repository root unless a command changes directory.

```sh
sh scripts/setup.sh
sh scripts/preflight.sh
{% if context.backend %}cargo fmt --manifest-path backend/Cargo.toml --all --check
cargo clippy --manifest-path backend/Cargo.toml --all-targets -- -D warnings
cargo test --manifest-path backend/Cargo.toml -- --include-ignored
cargo test --manifest-path backend/Cargo.toml -p {{ context.app_name }}-bin --test integration openapi_drift
{% endif %}{% if context.web %}(cd web && corepack pnpm install --frozen-lockfile)
(cd web && corepack pnpm build)
(cd web && corepack pnpm lint)
(cd web && corepack pnpm test)
{% endif %}{% if context.mobile %}(cd mobile && corepack pnpm install --frozen-lockfile)
(cd mobile && corepack pnpm typecheck)
(cd mobile && corepack pnpm lint)
(cd mobile && corepack pnpm test)
{% endif %}{% if context.mcp %}cargo test --manifest-path backend/Cargo.toml -p {{ context.app_name }}-mcp --test tool_drift
{% endif %}baukit doctor
```

`scripts/setup.sh` creates each local `.env` from its matching `.env.example` and appends newly added example assignments on later runs. It never replaces existing bytes. Existing assignments, including blank and exported assignments, count as local choices. If either file repeats a key, the first example assignment is the append candidate and any existing occurrence suppresses the append.{% if context.backend %} With `backend.image.target_cache_prefix` in `baukit.toml` or `CARGO_TARGET_CACHE_PREFIX` in the environment it also fills an absent or empty `CARGO_TARGET_CACHE_PREFIX` in the root `.env`.{% endif %}

## Agent skills

The template renders the Baukit agent skills for this product's capabilities into `.claude/skills` and `.agents/skills`, so Claude Code and Codex find them without an install step. `baukit check template-files` fails on a local edit. Put a skill of your own in its own folder in both places.

- `baukit-code-conformance` checks a change against the agent rules below before you call it done.
- `baukit-threat-model` updates `docs/threat-model.md` when you add a route, webhook, integration, queue or upload.
- `baukit-security-testing` writes the tests that prove those controls, such as the second-principal denial test.
- `baukit-quality-gates` explains each gate step and how to fix a red one.

## Agent rules

The block at the end of this file holds the shared Baukit agent rules. `AGENTS.md` is a symlink to this file, so every agent reads the same text. Do not edit the block by hand. After a Baukit upgrade, refresh it from the matching Baukit checkout:

```sh
cargo run --manifest-path <baukit>/cli/Cargo.toml --bin baukit -- check agent-docs --fix --root .
```

`baukit check agent-docs file-size suppressions lints patterns operability observability template-files fuzz-lockfile security security-txt policy trace-build proofs protocols overflow login-theme` fails when the block drifts, `AGENTS.md` is not the symlink, a source file grows past its line limit, or a suppression lacks a reason or exceeds the counts in `baukit-check.toml`, the backend lints drift from the Baukit baseline, an ast-grep pattern matches, a dashboard names an unknown metric, a Baukit-owned file changed, a strict product tracks `backend/fuzz/Cargo.lock`, the API wiring skips connect info or a rate limiter, a `security.txt` lacks `Contact` or a current `Expires`, a chart render breaks a Baukit Kyverno policy or bundle check, a Dockerfile or workflow turns on `BAUKIT_TRACE_VALIDATION`, a lease table, claim, web lock or `BroadcastChannel` has no entry in `models/protocols.toml`, a release build does not stop on an integer overflow, or a text of a Keycloak login theme is too faint in light or in dark. Those counts only go down.

{% if context.quality_strict %}Run the complete strict profile with:

```sh
sh scripts/quality-gate.sh
```

The gate runs its lanes in parallel and splits `BAUKIT_GATE_CORES` (default `nproc`) across them. Before a merge, `sh scripts/quality-gate.sh --affected origin/main` runs the fast checks plus the steps `quality.affected` selects for the changed files. A change to a shared path such as a lockfile, `baukit.toml` or a migration runs the full gate. Tag Playwright tests `@logic` to run them on desktop Chromium only. [docs/quality-gate.md](docs/quality-gate.md) describes the lanes, caches, emulator settings and time budget.

The strict gate checks local file links in the Markdown under `README.md`, `CLAUDE.md`, `AGENTS.md`, and `docs/`, also in files that are not added to Git yet. It skips files that Git ignores. It ignores external URLs and fragments. Pass a different list of repository-relative files or directories to `scripts/check-markdown-links.py` when product documentation lives elsewhere.

The strict runner requires the tools used by the enabled capabilities. Backend coverage needs `cargo-llvm-cov`, `cargo-nextest`, and Docker. Browser checks need the Playwright Chromium and WebKit binaries. Native checks need the Android SDK and Java 25. The iOS check prebuilds the native project and bundles JavaScript on Linux. It does not compile Objective-C or Swift.

Set `BAUKIT_BASE_REVISION` to the pull request base commit when running the migration guard outside CI. The default is the merge base with `origin/main`, then `HEAD^`, then the first commit. Add critical Playwright spec paths to `quality.critical_paths` in `baukit.toml`; the strict gate runs them on both WebKit projects `quality.webkit_repeats` times. `quality.full_stack_e2e` is false by default. When a product turns it on, it must provide an executable `scripts/full-stack-e2e.sh` that owns its services, fixtures, and cleanup.{% if context.backend %} `quality.openapi_compatibility` is `off` by default. Set it to `report` to list OpenAPI changes that can break clients, or `enforce` to fail on them. Record an intentional break with its reason in `docs/openapi-accepted-breaks.json`.{% endif %}

{% endif %}## Dependency and generated-file rules

Commit `Cargo.lock`{% if context.web %}, `web/pnpm-lock.yaml`{% endif %}{% if context.mobile %}, `mobile/pnpm-lock.yaml`{% endif %}. CI uses `--locked` or `--frozen-lockfile`. Use Corepack's pinned pnpm version. Do not use a globally installed pnpm.

{% if context.backend %}The Rust workspace declares its minimum supported Rust version in `backend/Cargo.toml`. Keep code compatible with that version. Regenerate `backend/openapi.json` {% if context.auth_enabled %}and `backend/permissions.json` {% endif %}with `sh scripts/openapi.sh`. List every committed TypeScript declaration in `openapi.consumers` in `baukit.toml`, then regenerate all of them with `sh scripts/openapi-client.sh`.

Applied files under `backend/migrations/` are immutable. Change the schema with a new forward migration. The strict profile compares existing migration files with the pull request base.

{% endif %}{% if context.web %}The Playwright suite runs Chromium and WebKit at desktop and mobile sizes. Keep the axe, keyboard, overlay, route-state, submit-guard, geometry, console-warning, and scroll specs active. Extend `web/e2e/qa.config.ts` when product routes or states change.

If `capabilities.pwa` becomes true, provide `web`'s `build:sw:check` command and commit its generated service-worker output. The strict runner treats drift as a failure.

{% endif %}{% if context.mobile %}Run Expo Doctor after changing Expo packages or app configuration. Changes to native dependencies, config plugins, or `mobile/app.config.ts` require the iOS bundle check and Android `assembleDebug`.

Use `make qa-android` or `make qa-ios` to open an isolated release build for exploratory testing. Run the matching `e2e-*-live` target against an open device, or use `make e2e-android` and `make e2e-ios` for a disposable Maestro run. iOS requires macOS and Xcode. Mobile-only products expose these targets through `make -C mobile`.

{% if not context.web %}If `capabilities.pwa` becomes true, the Expo web export serves the PWA. Provide `mobile`'s `build:sw:check` command and commit its generated service-worker output. The strict runner treats drift as a failure.

{% endif %}{% endif %}{% if context.mcp %}MCP tools live in `backend/crates/{{ context.app_name }}-mcp`. Call product services through ports, validate arguments, and declare the permissions of each tool with the constants in `backend/crates/{{ context.app_name }}-api/src/access.rs`. Review and regenerate `backend/mcp-tools.json` after changing schemas or scopes. Run `tool_drift` and follow `docs/remote-mcp.md` for OAuth configuration.

{% endif %}## Boundaries

{% if context.backend %}The backend crates follow the hexagonal split in the shared rules below. API, PostgreSQL, and other adapters implement the ports. The binary crate owns configuration and composition. Do not import Axum or SQLx into the domain crate, or adapter crates into services.

{% if context.auth_enabled %}Keep provider-specific authentication behavior inside the authentication adapter. Other backend code depends on verified identity, not provider names or claims.

Every route needs a rule in `backend/crates/{{ context.app_name }}-api/src/access.rs`. A route without one answers 403 to everyone. Pass routers that are merged late to `protect_routes`.

{% endif %}Run migrations as a release operation. Do not run them during API startup.

{% endif %}{% if context.web or context.mobile %}User-visible limits come from the root `limits.json`. Do not duplicate numeric limits in components.

Use semantic tokens from `@baukit/ui-tokens` for colors, spacing, typography, and motion. Do not add raw color values to components.

{% endif %}If the product enables offline sync later, every synced row needs an owner, stable client-generated ID, revision, `updated_at`, and soft-delete marker. Allocate the owner's next revision in the same transaction as each write. Local reads and writes stay inside the active identity partition, and the UI must not report success while pending or rejected mutations remain.

Full-stack external-service E2E is required only for changes that cross a real adapter boundary or alter the product-owned full-stack harness. Unit tests and hermetic browser tests remain the default for other changes.

<!-- baukit:agent-rules:start -->
<!-- baukit:agent-rules:end -->
