# baukit

[![CI](https://github.com/PatrickKoss/baukit/actions/workflows/ci.yml/badge.svg)](https://github.com/PatrickKoss/baukit/actions/workflows/ci.yml)
[![crates.io](https://img.shields.io/crates/v/baukit-runtime.svg?label=crates.io)](https://crates.io/crates/baukit-runtime)
[![npm](https://img.shields.io/npm/v/@baukit/api-runtime.svg?label=npm)](https://www.npmjs.com/package/@baukit/api-runtime)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

Build software with AI agents and still pass the audit.

baukit is a software factory for teams that use coding agents but cannot run them unsupervised. Agents plan, build, review and ship through a fixed chain of [skills](agent-skills/skills), and every step ends in a check a machine runs. A person approves the plan and the merge. What the agents build on is a kit of small Rust crates and TypeScript packages for the parts every product needs: auth, HTTP, jobs, sync, audit logs, erasure, telemetry and outbound calls. The [CLI](docs/guide/cli.md) wires them into a product that passes the same gate on day one.

*Baukit* is German for a construction kit.

> [!WARNING]
> **Under heavy development. Expect breaking changes.**
> Every component is on one `0.x` train and minor bumps break API before 1.0. Only the latest minor is supported, and there are no backports. **Pull requests are not accepted yet.** Issues and discussions are welcome.

## Who it is for

- Teams in regulated or large organisations that face security reviews, ISO 27001 or C5 audits and change control.
- Developers who want agents to write code they would sign.

## How the factory runs

```text
/baukit-plan -> approve decisions -> /baukit-orchestrate -> /baukit-review -> /baukit-fix-review -> approve merge -> /baukit-ship
```

[`/baukit-factory`](agent-skills/skills/baukit-factory/SKILL.md) runs the chain and stops twice for a person: once to approve the plan's decisions before code is written, and once to approve the merge and release. Each step writes a line to the plan's log, so a stopped run resumes where it ended.

- [`baukit-plan`](agent-skills/skills/baukit-plan/SKILL.md) turns a goal into tasks, each with the commands that accept it.
- [`baukit-orchestrate`](agent-skills/skills/baukit-orchestrate/SKILL.md) hands tasks to implementing agents in separate worktrees. It reruns every acceptance command itself before it merges a task, so "verified" means the orchestrator saw the command pass, not that an agent said so.
- [`baukit-review`](agent-skills/skills/baukit-review/SKILL.md) reviews the diff. A second agent tries to refute each finding, and each finding that survives names a command that shows it.
- [`baukit-fix-review`](agent-skills/skills/baukit-fix-review/SKILL.md) fixes the open findings and reruns their commands.
- [`baukit-ship`](agent-skills/skills/baukit-ship/SKILL.md) runs the gate, merges and releases when the person allowed it.

[Agent skills](docs/guide/agent-skills.md) installs the skills into a product and lists the ones for single tasks, such as adding an endpoint or writing a threat model.

## What a product gets

Nothing here depends on the CLI, and no crate pulls in the rest. The [guide index](docs/guide/README.md) has one line per crate and package.

| Capability | Crates | Packages | Guide |
|---|---|---|---|
| A service that starts, drains and reports health | [`baukit-runtime`](rust/crates/baukit-runtime), [`baukit-config`](rust/crates/baukit-config), [`baukit-http`](rust/crates/baukit-http), [`baukit-ops`](rust/crates/baukit-ops), [`baukit-openapi`](rust/crates/baukit-openapi), [`baukit-core`](rust/crates/baukit-core) | [`@baukit/api-runtime`](typescript/packages/api-runtime) | [Backend](docs/guide/backend.md) |
| Sign-in and token verification | [`baukit-auth`](rust/crates/baukit-auth) | [`@baukit/auth-web`](typescript/packages/auth-web), [`@baukit/auth-native`](typescript/packages/auth-native), [`@baukit/auth-node`](typescript/packages/auth-node) | [Authentication](docs/guide/auth.md) |
| Offline data and sync | [`baukit-sync`](rust/crates/baukit-sync) | [`@baukit/sync-client`](typescript/packages/sync-client), [`@baukit/data-contracts`](typescript/packages/data-contracts), [`@baukit/data-contracts-dexie`](typescript/packages/data-contracts-dexie), [`@baukit/data-contracts-expo-sqlite`](typescript/packages/data-contracts-expo-sqlite) | [Data and sync](docs/guide/data-and-sync.md) |
| Background jobs | [`baukit-jobs`](rust/crates/baukit-jobs) | none | [Jobs](docs/guide/jobs.md) |
| Remote MCP for AI clients | [`baukit-mcp`](rust/crates/baukit-mcp) | none | [Remote MCP](docs/guide/mcp.md) |
| Suites of linked products and entitlements | [`baukit-suite`](rust/crates/baukit-suite), [`baukit-events`](rust/crates/baukit-events) | [`@baukit/suite-client`](typescript/packages/suite-client), [`@baukit/events`](typescript/packages/events), [`@baukit/purchases-core`](typescript/packages/purchases-core), [`@baukit/purchases-revenuecat`](typescript/packages/purchases-revenuecat) | [Suite and platform](docs/guide/suite-and-platform.md) |
| Third-party integrations | [`baukit-integrations`](rust/crates/baukit-integrations), [`baukit-credential-vault`](rust/crates/baukit-credential-vault) | [`@baukit/integrations-client`](typescript/packages/integrations-client) | [Integrations](docs/guide/integrations.md) |
| Push and local notifications | [`baukit-push`](rust/crates/baukit-push) | [`@baukit/notifications-core`](typescript/packages/notifications-core), [`@baukit/notifications-expo`](typescript/packages/notifications-expo) | [Push and notifications](docs/guide/push-and-notifications.md) |
| Feature flags and kill switches | [`baukit-flags`](rust/crates/baukit-flags) | [`@baukit/flags-core`](typescript/packages/flags-core) | [baukit-flags](rust/crates/baukit-flags/README.md) |
| Erasure and data-subject requests | [`baukit-erasure`](rust/crates/baukit-erasure), [`baukit-data-subject`](rust/crates/baukit-data-subject) | [`@baukit/analytics-core`](typescript/packages/analytics-core) | [Privacy](docs/guide/privacy.md) |
| Tamper-evident audit log | [`baukit-audit`](rust/crates/baukit-audit), [`baukit-archive-s3`](rust/crates/baukit-archive-s3) | none | [Privacy](docs/guide/privacy.md#audit-log) |
| Outbound HTTP and rate limits | [`baukit-egress`](rust/crates/baukit-egress), [`baukit-resilience`](rust/crates/baukit-resilience), [`baukit-ratelimit`](rust/crates/baukit-ratelimit) | none | [Outbound HTTP and limits](docs/guide/outbound-and-limits.md) |
| Web and native UI foundations | none | [`@baukit/ui-tokens`](typescript/packages/ui-tokens), [`@baukit/a11y-core`](typescript/packages/a11y-core), [`@baukit/navigation`](typescript/packages/navigation), [`@baukit/localization-core`](typescript/packages/localization-core), [`@baukit/preferences-core`](typescript/packages/preferences-core), [`@baukit/pwa-web`](typescript/packages/pwa-web), [`@baukit/csp`](typescript/packages/csp), [`@baukit/type-guards`](typescript/packages/type-guards), [`@baukit/async`](typescript/packages/async), [`@baukit/eslint-config`](typescript/packages/eslint-config), [`@baukit/analytics-posthog-web`](typescript/packages/analytics-posthog-web), [`@baukit/analytics-posthog-native`](typescript/packages/analytics-posthog-native), [`@baukit/telemetry-web`](typescript/packages/telemetry-web), [`@baukit/telemetry-native`](typescript/packages/telemetry-native) | [Frontend](docs/guide/frontend.md) |
| Logs, traces and metrics | [`baukit-telemetry`](rust/crates/baukit-telemetry) | none | [Observability](docs/guide/observability.md) |
| Tests and conformance suites | [`baukit-test`](rust/crates/baukit-test), [`baukit-trace`](rust/crates/baukit-trace), [`baukit-sim`](rust/crates/baukit-sim) | none | [Quality gates](docs/guide/quality-gates.md) |

## Evidence an auditor can use

baukit does not certify anything. It produces the evidence your ISMS and your auditor work with.

- `baukit compliance render` maps a product's controls to ISO 27001:2022 Annex A, the SOC 2 Trust Services Criteria, ASVS 5.0 and TISAX (VDA ISA). The clause lists live in [`compliance/frameworks/`](compliance/frameworks). A clause no control maps to shows as `open`. See [Compliance](docs/guide/compliance.md).
- The same command writes the GDPR Art. 30 record of processing and the Art. 32 TOM document from the product's `data-inventory.toml`.
- [`docs/compliance/c5-customer-criteria.md`](docs/compliance/c5-customer-criteria.md) maps the BSI C5:2026 customer criteria to what baukit provides.
- `baukit compliance oscal` writes an OSCAL component definition, such as [baukit's own](compliance/oscal/component-definition.json).
- [`baukit evidence --release TAG`](docs/guide/compliance.md#collect-the-evidence-of-a-release) collects SBOMs, VEX, provenance, the gate summary, policy reports, restore drill records and the control matrix into one archive signed with the product's cosign key.
- [`baukit architecture`](docs/guide/cli.md#baukit-architecture) renders `docs/architecture.md` from the product's files, and `baukit check architecture` fails when it is stale.

baukit's own releases are not signed and carry no provenance attestation. [`release.yml`](.github/workflows/release.yml) attaches SBOMs and a VEX document to each release.

## How it stays correct

- One gate. [`scripts/ci-gate.sh`](scripts/ci-gate.sh) runs every CI job locally in parallel lanes, and each CI job calls one of its steps. On every push CI scaffolds fresh products and runs fmt, clippy `-D warnings`, the Docker-backed tests and an OpenAPI drift check against them. See [Quality gates](docs/guide/quality-gates.md).
- Lint rules without bulk suppressions. `baukit check` enforces the [shared agent rules](lint/agent-rules.md), and the suppression counts in [`baukit-check.toml`](baukit-check.toml) only go down.
- TLA+ models in [`models/`](models) check protocols such as the job lease, the erasure saga and the sync pull over every interleaving, and [trace validation](models/README.md) checks traces recorded from the code against those models.
- Kani proves pure kernels for every input within the bounds each harness states. Verus proves twins of production kernels, and equivalence tests tie each twin to the code. [Verification targets](docs/verification.md) lists every harness with its bounds and the known gaps.
- [`nightly.yml`](.github/workflows/nightly.yml) fuzzes every decoder of untrusted bytes in [`rust/fuzz`](rust/fuzz) and runs every Kani harness and every declared proof mutant.
- Generated products inherit security suites from `baukit-test` that send forged tokens to every operation and fail when a second principal reads the first one's data. The [security guide](docs/guide/security.md) says what each proof covers and what a product still owns.
- [`ci.yml`](.github/workflows/ci.yml) pins every action by commit SHA and runs cargo-deny, osv-scanner, gitleaks and zizmor. [Kyverno policies](deploy/platform/kyverno-policies) check the deployed manifests.

[ADR 0027](docs/adr/0027-verification-strategy.md) explains which tool covers which class of property.

## Quickstart

You need Docker, because `make test` runs the Docker-backed integration tests.

```bash
cargo install --git https://github.com/PatrickKoss/baukit --tag v0.52.0 --locked baukit-cli
baukit new orders --backend --web
cd orders && make check
```

You get a hexagonal Rust backend, a Vite React app with a typed client generated from the backend's OpenAPI schema, Docker builds, a Helm values file, CI and the agent skills. [Getting started](docs/guide/getting-started.md) has the prerequisites per flavor and the full walkthrough. [`examples/minimal-api`](examples/minimal-api) is a single-file service built on the crates alone.

## Documentation

- The [guide](docs/guide/README.md) walks through one task per page.
- [Contracts](docs/platform) hold the rules a product must follow or can rely on.
- [ADRs](docs/adr/README.md) explain why the architecture is the way it is.
- [Migrations](docs/migrations/README.md) say what changes for each breaking release.
- [Runbooks](docs/runbooks) say what to do when an alert fires.
- The [threat model](docs/threat-model.md) lists every trust boundary.

[`docs/README.md`](docs/README.md) maps the rest.

## Working on baukit itself

Three workspaces, no root workspace, so always pass a manifest path.

```text
rust/        library crates, plus rust/fuzz and rust/verus
typescript/  npm packages, pnpm + Turborepo
cli/         the baukit binary
templates/   what the CLI renders
models/      TLA+ models
examples/    minimal-api and the Expo conformance apps
```

```bash
make toolchain          # mise: Node 26.15.1, Temurin 25.0.4.1+1, Rust 1.100.1, Kani, Verus and the linters
mise exec -- make ci    # fmt, clippy, tests, the TypeScript gates and make verify
mise exec -- sh scripts/ci-gate.sh    # every CI job in parallel lanes
```

Each gate step builds with `RUSTC_WRAPPER=sccache` (or no wrapper without sccache), whatever `~/.cargo/config.toml` names, so two wrappers never share a target dir. A step whose target dir already holds read-only files stops before cargo runs and tells you to `rm -rf` that dir.

`make ci` ends with `make verify`, which runs Kani, the TLA+ models, the vector check, the migration checks and the workflow audit, so it needs Docker and Java. Mise installs Corepack with Node, at the version `mise.toml` pins. Corepack reads the pnpm pin in `typescript/package.json`. Docker and the Android SDK stay system dependencies. iOS work needs xtool with a Darwin SDK you generate from a manually downloaded `Xcode.xip`, and Linux has no iOS simulator. [Verification](docs/verification.md) and [releasing](docs/releasing.md) cover the rest.

## Status and license

Every crate publishes to crates.io and every `@baukit/*` package to npm. The CLI installs from a Git tag. Crates, packages and templates move together under one `vX.Y.Z` tag.

MIT. See [LICENSE](LICENSE).
