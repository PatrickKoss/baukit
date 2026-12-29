# ADR 0045: The map of a platform is rendered from its manifests and committed to the GitOps repository

## Status
Accepted, 2026-12-29.

## Context
`baukit architecture` draws one product. Nobody could see which app calls which other app, which vendors the whole
platform uses, or what the apps ask of the platform. Three sources can answer that:

- **A drawing by hand.** It is wrong after the next pull request, and nothing says so.
- **Traffic of the running cluster.** It shows only calls that happened while somebody recorded, and it needs an agent
  and access to the cluster.
- **The manifests.** They hold the address of nearly every peer, every custom resource and every network policy, but
  not whether a call ever happens.

## Decision
- `baukit platform architecture --write` renders what Flux would apply, reads the calls from it and from the
  `data-inventory.toml` of each app, and writes `docs/platform-architecture.md` and `docs/platform-architecture.json`
  into the GitOps repository. The page names apps and vendors, so that repository has to be private.
- `platform-map.lock` pins the commit of every app. A push to an app changes nothing until `--write --update` moves
  the lock.
- `--check` renders the locked commits again and compares bytes. It needs no cluster, and no network once the charts
  are cached. It names each arrow that came or went with both ends and the kind.
- `observed.json` in the root of the repository is the place for edges seen in traffic. Without it no arrow is solid,
  and the page says that nothing was observed. `baukit platform observe` writes it from Prometheus. A callee that only
  the calling pod names never makes an arrow solid.
- `destinations_rule` in `platform-map.toml` names a file for the `PrometheusRule` with every declared destination.
  `--write` and `--check` cover it like the other files, so it needs no cluster.
- Nodes with the same arrows share a box, so equal apps stay one box. The page draws vendors with two to four apps.
  A vendor that five apps use is a sentence, and one with a single app is in the picture of that app.
- Only kinds with the role `request` are in the picture of objects. Delivery and set-up go into a table.
- `## Gaps` lists what no render can know, and then each gap that this render found with its file.
- `baukit platform architecture` and `baukit architecture` share the Mermaid builder. `--png` draws the pictures with
  the pinned merman-cli and font, and fails when a picture reaches 4096 pixels.

## Enforced by
- `cli/tests/platform_render.rs`. On an invented platform without a network, a changed peer address makes `--check`
  fail with one new arrow, a Job with the time in its name changes nothing, and no value of a Secret reaches a file.
- The unit tests in `cli/src/platform/architecture/tests.rs` for boxes, the order of the input and the arrow styles.

## Consequences
CI of the GitOps repository needs a checkout of every app that contains the locked commit. A shallow clone lacks it,
and the map then has a gap where the app was, so `--check` fails.

A dotted arrow says that a file declares the call. It doesn't say that the call happens, and an address that exists
only in a Secret gives neither an arrow nor a gap.

A custom resource of a kind that baukit doesn't know fails the command until `platform-map.toml` names who acts on it.

## History
- 2026-12-29: accepted.
