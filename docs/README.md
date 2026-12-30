# baukit docs

Start with the [guide](guide/README.md) if you build a product with baukit. The rest of this folder holds the detail the guide links to.

## Guide

The [guide index](guide/README.md) also lists every crate and package.

- [Getting started](guide/getting-started.md)
- [Scaffolding](guide/scaffolding.md)
- [CLI](guide/cli.md)
- [Manifest](guide/manifest.md)
- [Backend](guide/backend.md)
- [Authentication](guide/auth.md)
- [Data and sync](guide/data-and-sync.md)
- [Offline requests](guide/offline-requests.md)
- [Jobs](guide/jobs.md)
- [Lease tables](guide/lease-tables.md)
- [Remote MCP](guide/mcp.md)
- [Suite and platform](guide/suite-and-platform.md)
- [Integrations](guide/integrations.md)
- [Push and notifications](guide/push-and-notifications.md)
- [Privacy](guide/privacy.md)
- [Audit archive](guide/audit-archive.md)
- [Data portability](guide/data-portability.md)
- [Compliance](guide/compliance.md)
- [BSI TR-03161 for health apps](guide/tr-03161.md)
- [Store readiness](guide/store-readiness.md)
- [PCI DSS SAQ A](guide/pci-saq-a.md)
- [Outbound HTTP and limits](guide/outbound-and-limits.md)
- [Resource budgets](guide/resource-budgets.md)
- [Frontend](guide/frontend.md)
- [Navigation](guide/navigation.md)
- [Observability](guide/observability.md)
- [Alert triage](guide/triage.md)
- [Feature flags](guide/feature-flags.md)
- [Flip a feature flag](guide/feature-flag-flip.md)
- [Deploying](guide/deploying.md)
- [Promote a canary by hand](guide/canary-manual-promotion.md)
- [Undo a release with migrations](guide/undo-release-with-migrations.md)
- [Local platform](guide/local-platform.md)
- [Quality gates](guide/quality-gates.md)
- [Settings of `baukit check`](guide/check-settings.md)
- [Snapshots and contracts](guide/snapshots-and-contracts.md)
- [Runtime assertions](guide/assertions.md)
- [Simulate a service](guide/simulation.md)
- [Record and replay](guide/replay.md)
- [Credentials](guide/credentials.md)
- [Security](guide/security.md)
- [Upgrading](guide/upgrading.md)
- [Agent skills](guide/agent-skills.md)

## Reference

- [Contracts](platform/) say what a product must do or can rely on. Start with the [compatibility matrix](platform/compatibility-matrix.md) and the [telemetry spec](platform/telemetry-spec.md).
- [Architecture decision records](adr/README.md) explain why baukit works the way it does today.
- [Migrations](migrations/README.md) list what a product changes for each breaking change.
- [Runbooks](runbooks/) say what to do when an alert fires, for [product services](runbooks/app/) and the [platform](runbooks/platform/).

## Working on baukit

- [Verification](verification.md) covers the gate, fuzzing, Kani, Verus, TLA+ and the shared vectors.
- [Releasing](releasing.md) is the release procedure.
- [Threat model](threat-model.md) lists every trust boundary and its controls.
