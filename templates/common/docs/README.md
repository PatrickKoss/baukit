# {{ context.app_name }} docs

Every file under `docs/` is linked from this page or from an index it links to. `baukit check docs`
fails on a doc that is not. Add a link here when you add a doc, and delete the doc when nobody
needs it any more. Plans live in `docs/plans/<slug>.md` while they are open, with an `Issue:` link and an
`End: YYYY-MM-DD` line, and go when they are done.

## Operators

- [Incident response](incident-response.md) says who reports what to whom, and by when.
- [Incidents](incidents/README.md) hold one blameless postmortem per incident, started from the [postmortem template](incidents/postmortem-template.md).
{% if context.backend %}- [Runbooks](runbooks/) hold one page per alert in `deploy/observability/rules/`.
  - [ApiHighErrorRatio](runbooks/api-high-error-ratio.md)
  - [Disaster recovery](runbooks/disaster-recovery.md)
  - [Canary aborted](runbooks/canary-aborted.md)
  - [Promote a canary by hand](canary-manual-promotion.md) ships a release whose canary analysis cannot pass.
{% endif %}
## Security and compliance

- [Threat model](threat-model.md) lists every trust boundary and its controls.
- [Architecture](architecture.md) shows the context and container views, data flows, interfaces and protocol models. `baukit architecture` renders it.
{% if context.web or context.mobile %}- [Accessibility statement](accessibility-statement.md) is the BFSG statement to publish before launch.
{% endif %}
## Developers

- [Architecture decision records](adr/README.md) say why the product is built the way it is.
{% if context.quality_strict %}- [Quality gate](quality-gate.md) runs every CI check locally. The template owns it.
- [Gate steps on another host](gate-remote-hosts.md) lets heavy gate steps run over SSH. The template owns it.
- [Gates that share a host](gate-shared-host.md) covers locks, slots, cores and load limits for several gates on one host. The template owns it.
{% endif %}- [Observability lint](observability-lint.md) checks metric names, dashboards and alerts. The template owns it.
{% if context.backend %}- [OpenAPI drift](openapi-drift.md) keeps the committed contract in step with the code. The template owns it.
{% endif %}{% if context.auth_enabled and context.backend %}- [Authentication providers](auth-providers.md) covers the identity provider this product uses.
{% endif %}{% if context.worker %}- [Durable jobs](durable-jobs.md) covers retention and recurring jobs in the worker.
{% endif %}{% if context.mcp %}- [Remote MCP](remote-mcp.md) covers the MCP tools and their OAuth setup.
{% endif %}{% if context.platform %}- [Platform receiver](platform.md) covers the hub connection and its settings.
{% endif %}
## Baukit guide

These recipes live in baukit's guide at the version this product is pinned to, so they never drift
from the template.

- [Resource budgets](https://github.com/PatrickKoss/baukit/blob/v{{ context.template_version }}/docs/guide/resource-budgets.md): the `limits.json` policy and the checks that read it.
{% if context.web or context.mobile %}- [Navigation](https://github.com/PatrickKoss/baukit/blob/v{{ context.template_version }}/docs/guide/navigation.md): `@baukit/navigation`, routes, back buttons and focus.
{% endif %}{% if context.backend %}- [Syncable tables](https://github.com/PatrickKoss/baukit/blob/v{{ context.template_version }}/docs/guide/data-and-sync.md#2-shape-each-syncable-table): columns, keys and tombstones for tables that offline clients pull.
- [Outbound providers](https://github.com/PatrickKoss/baukit/blob/v{{ context.template_version }}/docs/guide/outbound-and-limits.md): `GuardedClient`, destination names and open circuits in jobs.
- [Fake providers](https://github.com/PatrickKoss/baukit/blob/v{{ context.template_version }}/docs/guide/integrations.md#run-fake-providers-in-compose): a WireMock stack and `FAKE_SCENARIO` for manual integration testing.
{% endif %}- [Product documentation policy](https://github.com/PatrickKoss/baukit/blob/v{{ context.template_version }}/docs/guide/quality-gates.md#product-docs): what stays in `docs/` and what `baukit check docs` enforces.
