# ADR 0037: Each product's architecture description is generated from its inputs and checked for drift

## Status

Accepted, 2026-12-11.

## Context

Auditors and security reviewers ask for a description of the system: its
users, its trust zones, every connection with its protocol and identity, and
every third party that receives data. A hand-drawn diagram answers once and
then drifts with every new integration or network policy.

The facts already exist in files the product keeps current for other reasons:
the manifest, the data inventory, the chart values, the NetworkPolicies, the
OpenAPI document and the TLA+ models.

## Decision

`baukit architecture` renders `docs/architecture.md` from those files.

- Inputs: `baukit.toml` (with an optional `[architecture.operator]`),
  `data-inventory.toml`, `deploy/values.yaml`, the NetworkPolicies under
  `deploy/gitops`, `backend/openapi.json` and `models/`, plus the baukit
  protocol models of the capabilities the product uses.
- Output: a context view and a container view in Mermaid, a data flow table
  with the control on each edge, hosts, network policies, interfaces per
  OpenAPI tag and auth scheme, and the protocol models with their check
  status. The container view's subgraphs are the trust zones: Clients,
  Application, Data and External services, plus Outside the app chart when a
  caller runs there.
- A missing input becomes a line under `## Gaps`, never a guess.
- Each `[egress.*]` entry names its calling processes in `callers`. An edge to
  a recipient starts at such a process and carries only the data classes of the
  entries that name it. An entry without `callers` is a gap without an edge.
- The output is deterministic: sorted, no timestamps, no absolute paths.
- `baukit new` renders the file, the template-owned `make/baukit.mk` adds a
  `make architecture` target, and the product's `docs/README.md` links it.
- Compliance reuses it. `baukit compliance render` writes
  `c5-architecture.md`, which points the C5 criteria COS-03, COS-04, COS-06
  and OIS-03 at the file. `baukit evidence` bundles it as
  `controls/architecture.md`. The starter threat model lists the same trust
  zones.

## Enforced by

- `baukit check architecture` re-renders the file and fails when it is missing
  or differs. The product CI's `baukit check` list and the generated fixture
  gate run it.
- `cli/tests/architecture.rs` pins the render of a fixture product, checks
  that every snapshot flavor renders well-formed Mermaid that its check
  accepts, and that the threat model's trust zones equal the container view's
  subgraphs.
- `cli/tests/data_inventory.rs` and `cli/tests/evidence.rs` check the C5
  document and the bundle entry.

## Consequences

The description changes in the same commit as the input that changed it, and
review sees the diff. It shows only what the inputs state: edge identities
come from the capabilities, a product model's edges point at its README, and
the operator stays `TODO` until the manifest names one. Hosting provider
networks and firewalls stay outside it.

## History

- 2026-12-11: accepted with `baukit architecture` and the `architecture`
  rule of `baukit check`.
- 2026-12-12: external calls start at the processes `callers` names, no longer
  always at the API.
- 2026-12-14: `callers` takes `outside-chart` for a process that the product's
  chart does not deploy.
