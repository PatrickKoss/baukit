# Agent skills

Skills that teach Claude Code and Codex how to work in a Baukit product. `baukit new` renders the ones
that fit the product into `.claude/skills` and `.agents/skills`. The
[guide](../docs/guide/agent-skills.md) says which product gets which skill. Add one by hand with:

```sh
make install-skills TARGET=<product-dir>
# or, from anywhere, as files you can commit:
<baukit>/agent-skills/install.sh --target <product-dir> --copy [--claude] [--codex]
```

The installer uses whichever of the two folders exists, or the ones you pass. Without `--copy` it links to
the checkout. It refuses to overwrite a skill directory it did not create.

| Skill | Use it when |
|---|---|
| [`baukit-new-product`](skills/baukit-new-product/SKILL.md) | creating a product repository with `baukit new` |
| [`baukit-upgrade`](skills/baukit-upgrade/SKILL.md) | moving a product to a newer Baukit release train |
| [`baukit-add-endpoint`](skills/baukit-add-endpoint/SKILL.md) | adding or changing a backend route, DTO or OpenAPI contract |
| [`baukit-add-integration`](skills/baukit-add-integration/SKILL.md) | adding an external provider, OAuth connection, webhook or import worker |
| [`baukit-offline-sync`](skills/baukit-offline-sync/SKILL.md) | building outboxes, cursors, tombstones or multi-client sync |
| [`baukit-mirrored-domain-logic`](skills/baukit-mirrored-domain-logic/SKILL.md) | the same domain rule must run in Rust and TypeScript |
| [`baukit-localization`](skills/baukit-localization/SKILL.md) | adding locales, translating catalogs or fixing locale fallback |
| [`baukit-accessibility`](skills/baukit-accessibility/SKILL.md) | building or reviewing accessible web and native screens |
| [`baukit-observability`](skills/baukit-observability/SKILL.md) | wiring dashboards, alerts, recording rules or new metrics |
| [`baukit-quality-gates`](skills/baukit-quality-gates/SKILL.md) | choosing a quality profile or reading a quality-gate failure |
| [`baukit-code-conformance`](skills/baukit-code-conformance/SKILL.md) | `baukit check`, clippy or eslint fails and the code needs fixing, not suppressing |
| [`baukit-threat-model`](skills/baukit-threat-model/SKILL.md) | starting a product or adding a route group, integration, webhook or data class |
| [`baukit-docs`](skills/baukit-docs/SKILL.md) | cleaning up a product's `docs/` or fixing a `baukit check docs` failure |
| [`baukit-model`](skills/baukit-model/SKILL.md) | a protocol spans transactions, processes or devices and needs a TLA+ model |
| [`baukit-security-testing`](skills/baukit-security-testing/SKILL.md) | a threat-model row needs a test: fuzz, proptest, cross-tenant, SSRF or limits |
| [`baukit-critical-proofs`](skills/baukit-critical-proofs/SKILL.md) | money, authorization, idempotency, parser or erasure code may need a proof, or `baukit check proofs` fails |
| [`baukit-plan`](skills/baukit-plan/SKILL.md) | turning a goal into a plan with tasks, owned files and acceptance commands |
| [`baukit-orchestrate`](skills/baukit-orchestrate/SKILL.md) | running a plan with parallel agents and verifying every hand-back |
| [`baukit-review`](skills/baukit-review/SKILL.md) | reviewing a repo or diff into findings with evidence and acceptance commands |
| [`baukit-fix-review`](skills/baukit-fix-review/SKILL.md) | fixing the findings of a review doc and proving each fix |
| [`baukit-ship`](skills/baukit-ship/SKILL.md) | gating, opening the PR, merging and releasing a finished plan, then cleaning up |
| [`baukit-factory`](skills/baukit-factory/SKILL.md) | taking a goal from plan to shipped change with two human checkpoints |
| [`baukit-correct`](skills/baukit-correct/SKILL.md) | the same correction keeps coming back and should become a check, type, test or rule |
| [`baukit-alert-triage`](skills/baukit-alert-triage/SKILL.md) | an alert fires and needs hypotheses, evidence, blast radius and a report, without changing state |
| [`baukit-log-analysis`](skills/baukit-log-analysis/SKILL.md) | the errors behind an alert need LogQL queries, `trace_id` correlation into Tempo and redaction |
| [`baukit-metrics-analysis`](skills/baukit-metrics-analysis/SKILL.md) | a metric needs a RED or USE breakdown, a burn rate or a comparison with last week |
| [`baukit-postmortem`](skills/baukit-postmortem/SKILL.md) | an incident is over and needs a blameless postmortem with roles, timeline and legal clocks |
| [`baukit-model-based-testing`](skills/baukit-model-based-testing/SKILL.md) | a stateful component needs random call sequences compared against a reference model |
| [`baukit-simulation`](skills/baukit-simulation/SKILL.md) | a service needs seeded simulations with crashes and clock jumps, or a failing seed needs a replay |
| [`baukit-flags`](skills/baukit-flags/SKILL.md) | adding a feature flag, flipping a kill switch or deleting a flag at expiry |
| [`qa`](skills/qa/SKILL.md) | auditing a running app through its UI before a release |

Every skill lives in `skills/<name>/SKILL.md`. Add a row here when you add one.
