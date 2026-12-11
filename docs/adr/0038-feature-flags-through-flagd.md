# ADR 0038: Products declare feature flags in one file and read them from flagd through OFREP

## Status

Accepted, 2026-12-11.

## Context

Products need to ship code dark, turn a broken feature off during an incident, run experiments and
gate features by permission. Without a shared mechanism each product invents its own: environment
variables that need a restart, database rows nobody cleans up, or a hosted flag service that
receives user ids. Flags that outlive their release pile up as dead branches.

## Decision

- A product declares every flag in `flags.toml`: key, type, code default, the value flagd serves,
  owner, kind (`release`, `ops-killswitch`, `experiment`, `permission`), description and, for
  release flags and experiments, an expiry date.
- `baukit generate flags` writes typed Rust `FlagKey` constants, TypeScript key types with their
  defaults, and the flagd flag file from it. Code names flags by constant.
- At runtime flagd runs in the release's namespace (`flags.enabled` in the chart) and serves the
  flag file from a ConfigMap. A ConfigMap change takes effect without a restart.
- The API and worker evaluate through the `baukit-flags` port. `Flags::Flagd` calls flagd's OFREP
  endpoint through `baukit-egress`, limited to that one endpoint and 500 ms. `Flags::Static` holds
  fixed values for tests and products without flagd. Evaluation never fails: any error returns the
  code default with reason `ERROR`.
- Clients get flag values from the server, bootstrapped into the page or refreshed over OFREP
  through the product API, and keep them in memory only (`@baukit/flags-core`).
- Every evaluation records a span event and `baukit_feature_flag_evaluations_total{key,variant,reason}`.
- No hosted flag service receives the evaluation context.

## Enforced by

- `baukit check flags` (`cli/src/check/flags.rs`): every flag has an owner, a description and a
  default of its type; release flags and experiments have an expiry; an expired release flag
  fails; a key the code evaluates must be declared and a declared flag must be used; generated
  files must match `flags.toml`.
- `rust/crates/baukit-flags/tests/flagd.rs`, `unreachable.rs` and `telemetry.rs`: the OFREP adapter
  against a real flagd, the default on a stopped or unreachable flagd, and the span event and
  metric.
- `typescript/packages/flags-core/src/*.test.ts`: the in-memory store, the OFREP provider's
  defaults on failure, and `useFlag`.
- `scripts/test_chart_networkpolicy.py`: flagd admits only the release's API and worker on the
  OFREP port. Threat-model rows F-01 to F-03 list the controls.

## Consequences

Turning a feature off is a Git change or, in an incident, one ConfigMap edit, and the runbook
`docs/runbooks/platform/feature-flag-flip.md` describes both. Targeting rules beyond what flagd's
flag file can express stay out. A flag that is still used after its expiry blocks the gate, so
release flags get deleted or their date moved on purpose.

## History

- 2026-12-11: accepted with the `baukit-flags` skill, the feature flag guide and the flag flip
  runbook. The crate, the package, the chart's flagd and the `flags` check shipped before it.
