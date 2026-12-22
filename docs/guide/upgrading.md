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

To build against a baukit checkout instead of the registry, for example to try a release before
its tag, switch to a path source. The path names the checkout's `rust` directory:

```toml
[dependencies.baukit]
source = "path"
path = "/abs/path/to/baukit/rust"
```

The crates in `backend/Cargo.toml` then take `path = "<that directory>/crates/<crate>"` in place
of a version. A render with `--baukit-path` writes both, and a render with `--into-existing` and
`--baukit-path` rewrites the `[dependencies.baukit]` table of the copied `baukit.toml` to the path
source. The `@baukit/*` packages keep exact registry versions, or `file:` paths into the
checkout's `typescript/packages` that the render writes; `baukit doctor` rejects a `file:` or
`link:` pin to a packed tarball. Switch back to `source = "registry"` and versions before you
merge.

A product that overrides the gate's `step_images` and copies extra inputs from `BAUKIT_CONTEXT`
breaks under a path source, because that context then holds the checkout and not the product.
List those inputs as `[backend.image] build_inputs` in `baukit.toml`, regenerate the Dockerfile,
and drop the override. The template's `images` step copies each build input into the context.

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

The render of a product with `released_by = "external"` has no `deploy/gitops`. When a changelog
entry or a chart migration names files there, render a second time into another scratch directory,
from a copy of `baukit.toml` without the `released_by` key, and compare only `deploy/gitops`.

### Copy the template-owned files

The template owns the gate scripts, the workflows, the agent skills and the other files listed in
`.baukit/template-files.toml`. `baukit check template-files` names each one that is missing or differs from
the render of the installed CLI. It does so once `template_version` names the version of that CLI. While
`.upgrade-render` exists, copy them all and record the new hashes:

```sh
baukit check template-files | sed -n 's/^template-files: \(.*\): template-owned file .*/\1/p' |
  while read -r file; do
    mkdir -p "$(dirname "$file")"
    cp -p ".upgrade-render/$file" "$file"
  done
baukit check template-files --update
```

The check passed before the upgrade, so the copy loses no change of your product. If it did not, first move
your changes to `scripts/quality-gate.local.sh`. `--update` writes no template file.

### Files the chart needs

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
single quotes, so write gitleaks allowlist regexes that match either quote (`['"]leit_...`).

After every bump, regenerate the `@baukit/ui-tokens` output with `corepack pnpm --dir web run tokens`
and `corepack pnpm --dir mobile run tokens`, and commit the result. A new `@baukit/ui-tokens` can
change the generated files, as the `@generated` header did, and the gate regenerates them, so a
skipped step shows up as a dirty `tokens.ts` or `tokens.css` after the first gate run.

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
spec. A product whose web e2e stubs predate server-side consent also stubs `GET /me/consents` and
`PUT /me/consents/{purpose}`: every signed-in page reads them, and an unanswered call fails the smoke with
a network error. Under `"type": "module"` an e2e helper uses `import.meta.dirname`, because `__dirname` does
not exist there.

A file the template used to ship and a package now exports is a move, not only an import change,
when the package changed its signature. The package changelogs mark each such change with
`Breaking:` and show the old and new form.

Then refresh the generated pieces:

```sh
baukit check agent-docs --fix
baukit check template-files --update
baukit check security-txt --update
baukit generate dockerfile   # with a backend or a web app
sh scripts/lockfiles.sh
```

`agent-docs --fix` rewrites the managed rules block in `CLAUDE.md`. `template-files --update`
records the new hashes, and fails on a template-owned file the re-render did not write or that still differs from the template. `security-txt --update` sets `Expires` in every `security.txt`, the backend and web copies alike, to 364 days
from today; re-rendering never touches those files, because the product owns them, and keeps any `Policy` or `Canonical` lines you added. A product
created before `security.txt` existed gets the files from the re-render. `generate dockerfile` writes the new
version into the image files, and `baukit doctor` fails until you run it. Run `lockfiles.sh` after you changed the
`overrides` that a migration guide names, and then `corepack pnpm install` in `web/` and `mobile/`. `make lockfiles`
can stop in a fresh checkout, because it first installs the web packages from the old lockfile.

The READMEs and `docs/` name your baukit version in links and commands, and no check compares them. Find the old
version and replace it, except in the changelogs:

```sh
git grep -nF '<old version>' -- '*.md' ':!*CHANGELOG.md'
```

Keep unrelated dependency bumps out of this change.

A product created before `make/baukit.mk` existed gets the file with the
[template-owned files](#copy-the-template-owned-files), but its own `Makefile` does not include it. Add this
line once, at the end of the `Makefile`, so the targets baukit adds later reach the product without a merge:

```make
include make/baukit.mk
```

Then run `make architecture`, link `architecture.md` from `docs/README.md` and commit both.
`baukit check architecture` fails until the file exists and matches the product's files.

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
2. In `deploy/gitops/base/edge.yaml`, delete every Traefik `Middleware` and every
   `IngressRoute`. That includes Middlewares the product added itself, such as a rate limit:
   Traefik's entrypoint now sets the security headers, the limits and the retry, and the Gateway
   holds the certificate, so the `tls` block goes as well. Delete a bootstrap `TraefikService` too.
   Add one `HTTPRoute` per Service that no Flagger Canary routes (step 3 covers those):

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
3. A Flagger `Canary` on `provider: traefik` is denied by the platform policy
   `restrict-tenant-canaries`. Move it to `provider: gatewayapi:v1` and name the environment's
   product Gateway and host under `spec.service`:

   ```yaml
   spec:
     provider: gatewayapi:v1
     service:
       gatewayRefs:
         - {name: <app>-production, namespace: traefik, sectionName: api}
       hosts:
         - <app>.<domain>
   ```

   Flagger writes the HTTPRoute for the canaried Service, named after it, from `gatewayRefs` and
   `hosts`. Delete the product's own HTTPRoute for that Service, or the two routes fight over the
   host. Each environment's Canary names its own Gateway and host, so the overlay patches in the
   next step skip that route.
4. In `deploy/gitops/testing/kustomization.yaml` and `deploy/gitops/production/kustomization.yaml`,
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

5. Drop mentions of the `IngressRoute` from `deploy/gitops/README.md`.
6. Search the product's own scripts and tests for `IngressRoute`, `Middleware`, `TraefikService`
   and a hardcoded chart version. A script that renders the gitops tree and asserts on the edge
   now asserts on the HTTPRoutes and reads the chart version from `ref.tag` in
   `deploy/gitops/base/chart-source.yaml`.

A fresh render with the product's `baukit.toml`, as above, has these files to compare against.
Its `deploy/gitops` has no Canary; keep the product's. A product with `released_by = "external"`
renders them only from a copy of `baukit.toml` without that key, as
[Apply template changes](#apply-template-changes) describes.

## Inside the first day

pnpm refuses a package for a day after its publish when `minimumReleaseAge` is set, and that
covers the `@baukit/*` packages your pins pull in transitively. Print the exclusions
with the CLI of the new release:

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
cargo test --manifest-path backend/Cargo.toml --test integration openapi_drift
```

A product that still has one test program per file runs `--test openapi_drift` instead.

Run the web and mobile installs, builds, lint and tests for the apps you have. In a strict
product finish with the gate, pointing the migration guard at the commit before the upgrade:

```sh
BAUKIT_BASE_REVISION=<pre-upgrade-commit> sh scripts/quality-gate.sh
```

The guard then fails if the upgrade rewrote an applied migration instead of adding one.

## Roll out the upgrade

The platform and the products upgrade on their own. Look in the [migration guides](../migrations/README.md) of
the release for a step that has to happen on one side first. Then roll out the product:

1. Merge the upgrade as one change. Both overlays share `deploy/gitops/base`, so Flux applies the new chart and
   the values in `base` to testing and production at once, while both still run the old images. Put a value that
   needs the new image, such as a process that the old image does not have, into the overlay of an environment
   after that environment runs the new image.
   Flux can reconcile the new values once against the old chart, before the source controller has fetched the
   new tag. The HelmRelease then shows a values schema Warning event for that attempt. The next reconcile uses
   the new chart, and the Warning needs no action.
2. Let `release.yml` pin the new images in testing. The chart runs the `migrate` image as a Job before it changes
   the pods, so new tables, triggers and grants are there when the new code starts. The old pods still run during
   the Job, so a migration may not remove what they read.
3. Run the cleanup statements of the migration guides, such as deleting a queued job without a handler, after the
   last old pod has stopped. An old worker can queue the job again.
4. Check testing, then run `promote.yml`. Do step 3 again in production.

A product released by another repository follows the same order there.

## Reference

- `templates/common/CHANGELOG.md`
- [`docs/platform/compatibility-matrix.md`](../platform/compatibility-matrix.md)
- [`docs/migrations/README.md`](../migrations/README.md)
- [`agent-skills/skills/baukit-upgrade/SKILL.md`](../../agent-skills/skills/baukit-upgrade/SKILL.md)
- [The baukit CLI](cli.md)
- [ADR 0008: release train and support policy](../adr/0008-release-train-and-support-policy.md)
