# Release check and image start

This guide is for products with a backend. It covers three changes of the generated files.

## What changed

- Every image that runs carries the label `dev.baukit.version` with the Baukit version that generated
  its Dockerfile.
- `scripts/release.sh` and `scripts/promote.sh` run `scripts/check-release.sh` after they write the pins
  and before they commit. The check fails when the registry lacks a pinned digest, when a product image
  has no label or another version than the `baukit-app` chart of the overlay, and when the registry
  cannot be reached. The scripts then restore the old pins.
- The gate step `images` of the strict profile builds every backend image, applies the migrations with
  the `migrate` image and starts the `api` image until `/readyz` answers 200. It does so only when
  `backend/Dockerfile`, `backend/Cargo.lock` or a file that `include_str!` or `include_bytes!` reads
  changed since the base.

The gate also gives Playwright at most 8 workers, and at most 4 since 0.51.3. Set `E2E_WORKERS` under `[gate.worker-caps]` in
`baukit.toml` for another number. A browser step of your own that passes the gate's whole share gets past the
cap. Search `scripts/quality-gate.local.sh` for `E2E_WORKERS=` and `--workers=`, and use
`${E2E_WORKERS:-$workers}` there. With 13 and more workers, browser tests of a product ran into their 30-second
limit.

## What to do

1. Run `baukit generate dockerfile` and commit the files.
2. [Copy the template-owned files](../guide/upgrading.md#copy-the-template-owned-files). They include the
   release scripts and workflows, and the scripts of the image step.
3. When another repository releases the product, that repository runs
   `baukit release check --root PRODUCT --overlay testing` after it writes the pins and before it
   commits them, with the `baukit` version of the chart.
4. Remove `images` from the `backend/crates/**` and `backend/Cargo.toml` entries of
   `[quality.affected]`. The step runs always and looks at the changed files itself.
5. Run the image once with `BAUKIT_BASE_REVISION=HEAD sh scripts/quality-gate.sh --step images`. If the
   API needs more settings to start, write them as `NAME=VALUE` lines to `backend/image-smoke.env`. The
   file is committed, so use placeholders for secrets. From 0.47.1 the `AUTH` settings of a product with
   sign-in are in this file too. Delete the ones your API does not have.
6. Release to testing before you promote. Images from before this change have no label, so a promotion
   of them fails the check.

The machine that runs `scripts/release.sh` needs `cargo` and `git`, and Docker with a login to the
registry. The first run of the check clones Baukit at the pinned version into
`~/.cache/baukit/checkouts`. Set `BAUKIT_ROOT` to use a checkout you already have.

From 0.47 the script refuses a checkout whose commit differs from the one that published the `baukit-core` crate
in `backend/Cargo.lock`. Copy `scripts/check-release.sh`, `scripts/baukit-commit.py` and
`scripts/release-dry-run.test.py` together. There is no commit hash to add. The crates in `backend/Cargo.lock`
and the script need the same Baukit version, and the crates must come from crates.io or a Git tag.
