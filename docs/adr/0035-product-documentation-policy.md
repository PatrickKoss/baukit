# ADR 0035: A product's docs are an index, current pages and ADRs, and baukit check docs keeps them that way

## Status

Accepted, 2026-12-11.

## Context

Product `docs/` trees grew by accretion. Plans stayed after they shipped,
upgrade and adoption trackers sat next to guides, ADRs used several formats or
none, and pages carried absolute paths from one developer's machine. An agent
reading the tree could not tell the current design from a finished plan.

Baukit's own docs already follow one shape, checked by
`scripts/test_docs_inventory.py`. Products had no equivalent.

## Decision

A product's `docs/` holds current pages only, reachable from one index.

- `docs/README.md` is the index. Every Markdown file under `docs/` is reachable
  from it through links, except plans under `docs/plans/`.
- `docs/adr/README.md` lists every ADR and holds the format: the sections
  Status, Context, Decision, Enforced by, Consequences and History. The status
  is `Proposed`, `Accepted`, `Amended YYYY-MM-DD`, `Superseded by NNNN` or
  `Deferred`.
- A plan lives in `docs/plans/` while work is open. A finished plan is
  deleted; its decisions move into ADRs and its results into the guide.
- Upgrade, adoption and audit trackers are not docs. The changelog and the
  pull requests hold that history.
- No page names a machine's home directory.
- Once `baukit.toml` sets `[release] live = true`, the threat model holds no
  `TODO(owner)`.
- `baukit new` renders both indexes and ADR 0001 in this format. Content that
  is the same for every product, such as navigation and resource budgets,
  lives in baukit's guide, and the product index links it at the pinned tag.
- An exception is a `[[docs.waivers]]` entry in `baukit-check.toml` with a
  finding kind, a path and a reason. A waiver without a reason, or one that
  no longer matches a finding, is itself a finding.

The `baukit-docs` agent skill walks a product through the cleanup and shows one
example per doc type.

## Enforced by

- `baukit check docs` (`cli/src/check/docs.rs`, tests in
  `cli/src/check/docs_tests.rs`). It reports the finding kinds `unindexed`,
  `adr`, `plan`, `tracker`, `home-path` and `threat-model-todo`. It runs only
  in a tree with `baukit.toml`.
- `scripts/test_docs_inventory.py` holds baukit's own docs to the same index,
  ADR format and home path rules.

## Consequences

An agent or a new maintainer can trust that a page under `docs/` describes the
product as it is. Products give up keeping plans and trackers as a record;
that record lives in git history. Existing products need one cleanup pass
before the rule passes, and generated docs that change with each release are
linked from baukit instead of copied.

## History

- 2026-12-11: accepted with the `docs` rule of `baukit check` and the
  rendered indexes.
