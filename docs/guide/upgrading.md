# Upgrade a product to a new baukit release

baukit ships crates, npm packages, templates and the Helm chart as one release train with one
version. This page moves a product from one train to the next. At the end every pin names the
new version, the template-owned files carry the release's changes, and the product's checks pass.

There is no `baukit upgrade` command. You bump the pins, apply the changelog, and let
`baukit doctor` tell you what still disagrees. [ADR 0008](../adr/0008-release-train-and-support-policy.md)
covers the release train and the support window.

## Before you start

1. Start from a clean worktree and note the capabilities, profile and `[dependencies.baukit]`
   source in `baukit.toml`.
2. Read every `templates/common/CHANGELOG.md` entry after your `template_version`, and the
   target's section of `docs/platform/compatibility-matrix.md`.
3. Install the CLI from the target tag:

   ```sh
   cargo install --git https://github.com/PatrickKoss/baukit --tag vX.Y.Z --locked baukit-cli
   ```

## Bump the pins

All components move together. Mixed versions fail doctor.

1. Set every `baukit-*` crate in `backend/Cargo.toml`, and in `backend/fuzz/Cargo.toml` when it
   exists, to the target version.
2. Set every `@baukit/*` dependency in `web/package.json` and `mobile/package.json` to the exact
   target version.
3. In `baukit.toml`, set `template_version` and `[dependencies.baukit] version` to the target.
   A product still on `source = "git"` moves to `source = "registry"`.
4. Keep your `[quality]` thresholds, critical paths and `openapi.consumers`.

## Apply template changes

Apply each changelog migration to the files it names. Do not re-render into the product itself.
On a product that has diverged from the template, `--into-existing --force --dir .` reports
hundreds of conflicts and writes every template file the product deleted or renamed, such as
duplicate migrations and replaced app files.

List what the template would change first. `--dry-run` writes nothing:

```sh
baukit new NAME <the product's capability flags> --into-existing --dir . --dry-run
```

It prints `add PATH` for each template file the product lacks and `differs PATH` for each file
that differs from the render. Most `add` lines on a diverged product are files it removed or
renamed on purpose; take only the ones a changelog entry names. To read the differences, render
into a scratch directory with the product's own manifest:

```sh
mkdir -p .upgrade-render
cp baukit.toml .upgrade-render/
baukit new NAME <the product's capability flags> --into-existing --dir .upgrade-render --skip-lockfiles
diff -ru --exclude=node_modules --exclude=target .upgrade-render . | less
```

Use the flags that reproduce `baukit.toml`: the capabilities, `--auth`, `--quality`, and
`--baukit-path` for a path dependency. The copied manifest keeps the render's ports, auth and
gitops settings equal to the product's. Copy back only the files the changelog entries name, and
new files the product should own. Delete `.upgrade-render` when you are done.

Do not render without the copied manifest. That render picks its own port offset and the default
gitops settings, and a product with `[gitops] released_by = "external"` gets release workflows and
deploy files it must not have.

Besides the files the changelog names, a release that moves the Helm chart needs these in the
same change:

- A baukit commit that `scripts/quality-gate.local.sh` pins moves to the commit of the tag that
  `scripts/quality-gate.sh` checks out (`v<template_version>`), or the gate's preconditions fail.
- `ref.tag` in `deploy/gitops/base/chart-source.yaml` names the target tag. Bump it together with
  the crates. A product test that compares the chart against the Baukit version fails on either
  bump alone. Such a test reads `template_version` from `baukit.toml` or the `ref.tag` above, not
  `[dependencies.baukit] version`: a product with a path source has no version there.
- The chart values follow the chart's migrations. From 0.40 the chart refuses an `ingress` block.
  [Move from ingress to HTTPRoutes](#move-from-ingress-to-httproutes) lists every file.

When the target adds `baukit-format`, run it in its own commit and land that commit together with
the template-owned files of the upgrade. The formatter rewrites template-owned scripts, so the
formatting commit alone fails `baukit check template-files`. It also turns double quotes into
single quotes, so write gitleaks allowlist regexes that match either quote (`['"]leit_...`), and
regenerate `@baukit/ui-tokens` output after formatting if your generator predates the
`@generated` marker.

When the target adds the `maestro-lint` step, existing flows fail it, for example a `tapOn` by
index. Give those elements a `testID` and tap by id. Run the linter with
`bash mobile/scripts/qa/maestro-lint.sh`; it needs bash.

A product created before the root error boundary reported crashes needs the client telemetry relay
in its backend. Mount `client_telemetry_router` with the late routers inside the IP rate limiter,
the way a fresh render does, and add its row to `docs/threat-model.md`. A product whose
route-observability conformance test (`baukit_test::assert_route_observability`) probes the
composed API router lists `POST /telemetry/v1/logs` with its other undocumented routes and passes
it to `without_forced_failure`: the relay has no port to fail, so it answers the forced-failure
probe with 400. A fresh render probes only the API crate's router, which does not mount the relay. A web product whose e2e
helpers predate `collectPageErrors` copies `web/e2e/tests/console-warnings.ts` before the smoke
spec. Under `"type": "module"` an e2e helper uses `import.meta.dirname`, because `__dirname` does
not exist there.

A file the template used to ship and a package now exports is a move, not only an import change,
when the package changed its signature. The package changelogs mark each such change with
`Breaking:` and show the old and new form.

Then refresh the generated pieces:

```sh
baukit check agent-docs --fix
baukit check template-files --update
baukit check security-txt --update
make lockfiles
```

`agent-docs --fix` rewrites the managed rules block in `CLAUDE.md`. `template-files --update`
records the new hashes, and fails on a template-owned file the re-render did not write or that still differs from the template. `security-txt --update` sets `Expires` in every `security.txt`, the backend and web copies alike, to 364 days
from today; re-rendering never touches those files, because the product owns them, and keeps any `Policy` or `Canonical` lines you added. A product
created before `security.txt` existed gets the files from the re-render. Keep unrelated dependency bumps out of this change.

## Move from ingress to HTTPRoutes

Chart 0.40 routes through the product Gateways `traefik/<app>-testing` and
`traefik/<app>-production`, which the platform creates. A product on an older chart fails
`baukit-check`, `deploy-values` and the gitops render with "ingress was removed in chart 0.40"
until it makes these changes in one commit, together with the crate bump and the `ref.tag` in
`deploy/gitops/base/chart-source.yaml`.

1. Delete the `ingress` block from `deploy/values.yaml`:

   ```yaml
   ingress:
     enabled: false
     hosts:
       - host: app.example.com
         paths:
           - path: /v1
             pathType: Prefix
   ```

   Delete `ingress:` and its keys from the `values` of `deploy/gitops/base/helmrelease.yaml` too.
2. In `deploy/gitops/base/edge.yaml`, delete every Traefik `Middleware` (headers, retry, web
   headers) and every `IngressRoute`. Traefik's entrypoint now sets the security headers and the
   retry, and the Gateway holds the certificate, so the `tls` block goes as well. Add one
   `HTTPRoute` per Service:

   ```yaml
   apiVersion: gateway.networking.k8s.io/v1
   kind: HTTPRoute
   metadata:
     name: <app>
   spec:
     parentRefs:
       - name: <app>
         namespace: traefik
         sectionName: api
     hostnames:
       - <app>.invalid
     rules:
       - backendRefs:
           - name: <app>
             port: 80
   ```

   A web client gets a second route named `<app>-web` with `sectionName: web` and backend
   `<app>-web`. Keep the labels your other resources carry.
3. In `deploy/gitops/testing/kustomization.yaml` and `deploy/gitops/production/kustomization.yaml`,
   replace the patches that target `traefik.io/v1alpha1` `IngressRoute` and rewrite
   `/spec/routes/0/match`. One patch points every `HTTPRoute` at the environment's Gateway, and one
   per route sets its host:

   ```yaml
   - target:
       group: gateway.networking.k8s.io
       version: v1
       kind: HTTPRoute
     patch: |-
       - op: replace
         path: /spec/parentRefs/0/name
         value: <app>-testing
   - target:
       group: gateway.networking.k8s.io
       version: v1
       kind: HTTPRoute
       name: <app>
     patch: |-
       - op: replace
         path: /spec/hostnames/0
         value: <app>-testing.<domain>
   ```

4. Drop mentions of the `IngressRoute` from `deploy/gitops/README.md`.

A fresh render with the product's `baukit.toml`, as above, has these files to compare against.

## Inside the first day

pnpm refuses a package for a day after its publish when `minimumReleaseAge` is set, and that
covers the `@baukit/*` packages your pins pull in transitively. Print the exclusions:

```sh
baukit generate release-age-excludes
```

Paste each block into the `pnpm-workspace.yaml` it names, and delete it once the release is a day
old.

## Verify

```sh
baukit doctor
baukit check
make check
baukit generate openapi-client
cargo test --manifest-path backend/Cargo.toml --test openapi_drift
```

Run the web and mobile installs, builds, lint and tests for the apps you have. In a strict
product finish with the gate, pointing the migration guard at the commit before the upgrade:

```sh
BAUKIT_BASE_REVISION=<pre-upgrade-commit> sh scripts/quality-gate.sh
```

The guard then fails if the upgrade rewrote an applied migration instead of adding one.

## Reference

- `templates/common/CHANGELOG.md`
- [`docs/platform/compatibility-matrix.md`](../platform/compatibility-matrix.md)
- [`docs/migrations/README.md`](../migrations/README.md)
- [`agent-skills/skills/baukit-upgrade/SKILL.md`](../../agent-skills/skills/baukit-upgrade/SKILL.md)
- [The baukit CLI](cli.md)
- [ADR 0008: release train and support policy](../adr/0008-release-train-and-support-policy.md)
