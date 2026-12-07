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

Apply each changelog migration to the files it names. To pick up files the new template adds,
re-render into the product as [scaffold a product](scaffolding.md#add-files-to-an-existing-product)
describes:

```sh
baukit new NAME <the product's capability flags> --into-existing --force --dir .
```

It writes only missing files and lists the ones that differ in `baukit-conflicts.txt`. The
product's `baukit.toml` drives this render, so ports, auth and gitops settings stay the product's.

Do not compare against a fresh `baukit new` in another directory. That render has no manifest, so
it picks its own port offset and the default gitops settings. Its dev ports differ from the
product's, and a product with `[gitops] released_by = "external"` gets release workflows and
deploy files it must not have.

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
records the new hashes, and fails on a template-owned file the re-render did not write or that still differs from the template. `security-txt --update` sets `Expires` in every `security.txt` to 364 days
from today; re-rendering never touches those files, because the product owns them, and keeps any `Policy` or `Canonical` lines you added. A product
created before `security.txt` existed gets the files from the re-render. Keep unrelated dependency bumps out of this change.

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
