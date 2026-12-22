---
name: baukit-upgrade
description: Move a generated product to a newer coordinated Baukit release train and verify dependency, template, API, backend, mobile, and web compatibility. Use when bumping Baukit registry pins, responding to Renovate release-train changes, or resolving `baukit doctor` version drift.
---

# Upgrade a Baukit product

Upgrade every Baukit component as one release train. No single command does it. You bump the pins, apply
the migrations and let the checks tell you what still disagrees. `<baukit>/docs/guide/upgrading.md` has every
detail; this skill gives the order and the traps. In this skill `<baukit>` is the checkout of the target
version, so clone `vX.Y.Z` first.

## Prepare

1. Start with a clean worktree. Record the capabilities, quality profile and dependency source in `baukit.toml`
   and the sha you start from.
2. Install the CLI from the target tag. It is not on crates.io:

   ```sh
   cargo install --git https://github.com/PatrickKoss/baukit --tag vX.Y.Z --locked baukit-cli
   ```

3. Read `<baukit>/docs/migrations/README.md`, every section after your version. Each item says what a product
   has to do and links a page where the change is larger. Write down which items apply to this product.
4. Read the entries after your version in `<baukit>/templates/common/CHANGELOG.md` and the target's section in
   `<baukit>/docs/platform/compatibility-matrix.md`.

## Bump the pins

1. Set every `baukit-*` crate in `backend/Cargo.toml`, and in `backend/fuzz/Cargo.toml` if it exists, to the
   target version.
2. Set every `@baukit/*` dependency in `mobile/package.json` and `web/package.json` to the exact version.
3. Set `template_version` and `[dependencies.baukit].version` in `baukit.toml`.
4. Set `ref.tag` in `deploy/gitops/base/chart-source.yaml` to the target tag when the file exists.
5. pnpm refuses a `@baukit/*` release for a day after the publish (`minimumReleaseAge`). Within that day, paste
   the blocks this command prints into the `pnpm-workspace.yaml` files it names. Remove them a day later:

   ```sh
   baukit generate release-age-excludes
   ```

## Apply the template changes

1. Render the target into a scratch directory with the product's own manifest, and compare:

   ```sh
   mkdir -p .upgrade-render
   cp baukit.toml .upgrade-render/
   baukit new <name> <the product's capability flags> --into-existing --dir .upgrade-render --skip-lockfiles
   diff -ru --exclude=node_modules --exclude=target .upgrade-render . | less
   ```

   Never render into the product itself: it writes back every template file the product deleted or renamed.
2. Copy the template-owned files, the ones `.upgrade-render/.baukit/template-files.toml` lists, unless the
   product forked them on purpose. Copy product files only where a migration names them.
3. For a forked file, read the diff between the old and the new render and carry that change over by hand. Say
   in the report which files stay forked and why.
4. Keep `[quality]` thresholds, critical paths and every `openapi.consumers` entry.
5. Delete `.upgrade-render`.

Then refresh what the CLI generates:

```sh
baukit check agent-docs --fix
baukit check template-files --update
baukit check security-txt --update
baukit generate dockerfile   # with a backend or a web app
sh scripts/lockfiles.sh
make architecture
```

`template-files --update` writes no template file. It records the hashes of the files you copied and fails on
one that is missing or still differs from the render. Copy the file, do not edit the hash.

Run `corepack pnpm --dir web run tokens` and the same for `mobile`, and commit the output.

## Settings, secrets and data

A green build does not prove that the new version starts. Check these before the deploy:

- New or renamed secrets and settings. `<binary> --check-config` loads the configuration of an environment and
  exits without serving (`<baukit>/docs/migrations/startup-configuration-checks.md`).
- Secrets mounted as files and reloaded without a restart (`secrets-reload.md`).
- The root key of the managed data keys, and the order of its migration (`managed-data-keys.md`).
- New SQL migrations. Add them after the product's last one and never edit an applied file.
- A table whose rows expire without a purge, or without a backup. `baukit check maintenance` finds the first.

## Verify

```sh
baukit doctor
baukit check --root .
```

`doctor` finds mixed versions, missing files and OpenAPI paths that do not exist. `check` runs every rule.

A strict product then runs the gate. `BAUKIT_BASE_REVISION` makes the migration guard compare with the sha from
before the upgrade:

```sh
BAUKIT_BASE_REVISION=<sha before the upgrade> sh scripts/quality-gate.sh
```

A standard product runs `make check` with a backend and the commands of `.github/workflows/ci.yml`. Read the
final diff: one target version, regenerated files, the migrations that apply, and no file of the product lost.
With a web client, run `make ui-explore` against the running stack to find pages that broke
(`<baukit>/docs/migrations/ui-explore.md`).
