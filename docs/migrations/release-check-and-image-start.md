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

The gate also gives Playwright at most 8 workers. Set `E2E_WORKERS` under `[gate.worker-caps]` in
`baukit.toml` for another number.

## What to do

1. Run `baukit generate dockerfile` and commit the files.
2. Copy `scripts/check-release.sh`, `scripts/release.sh`, `scripts/promote.sh`,
   `scripts/release-dry-run.test.py`, `.github/workflows/release.yml`, `.github/workflows/promote.yml`
   and the `release-digests` job of `.github/workflows/ci.yml` from a fresh render. When
   another repository releases the product, skip this step. That repository runs
   `baukit release check --root PRODUCT --overlay testing` after it writes the pins and before it
   commits them, with the `baukit` version of the chart.
3. Copy `scripts/backend-image-inputs.py`, `scripts/backend-image-smoke.sh` and their tests. With the
   strict profile also copy `scripts/quality-gate.sh`, `scripts/gate.py`, `scripts/gate_results.py` and
   `docs/quality-gate.md`.
4. Remove `images` from the `backend/crates/**` and `backend/Cargo.toml` entries of
   `[quality.affected]`. The step runs always and looks at the changed files itself.
5. Run the image once with `BAUKIT_BASE_REVISION=HEAD sh scripts/quality-gate.sh --step images`. If the
   API needs more settings to start, write them as `NAME=VALUE` lines to `backend/image-smoke.env`. The
   file is committed, so use placeholders for secrets.
6. Release to testing before you promote. Images from before this change have no label, so a promotion
   of them fails the check.

The machine that runs `scripts/release.sh` needs `cargo` and `git`, and Docker with a login to the
registry. The first run of the check clones Baukit at the pinned version into
`~/.cache/baukit/checkouts`. Set `BAUKIT_ROOT` to use a checkout you already have.
