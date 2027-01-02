# Run the quality gate

A generated product ships one gate that runs the same checks on your machine and in CI. This page
explains the standard and strict profiles, how to run the strict gate locally, what each lane
does, and how to read a failure. At the end you can run the gate, narrow it to changed paths, and
tune it through `baukit.toml`.

## Pick a profile

`baukit new --quality standard|strict` picks the profile and writes it to `quality.profile`.

The standard profile renders one GitHub Actions job per concern in `.github/workflows/ci.yml`:
`generated-scripts`, `repository-lint`, `baukit-doctor`, `backend`, `backend-msrv`, `api-drift`,
`docker-build`, `web`, `web-coverage`, `e2e-web`, `mobile`, `mobile-coverage` and
`observability-lint`, each present only when its capability is. Locally, `make check` runs
preflight, format, lint, tests with `--include-ignored`, the script tests, and the web and mobile
checks.

The strict profile renders two jobs, `generated-scripts` and `strict-quality`. The second runs
`sh scripts/quality-gate.sh`, and so does `make ci`. The generator reads capabilities first: a
backend gets coverage, MSRV, migration, OpenAPI and production-image checks, a web app gets unit
coverage plus the Chromium and WebKit Playwright suites, and a mobile app gets Expo Doctor, lint,
type checks, Jest coverage, an iOS JavaScript bundle and Android `assembleDebug`. A missing
capability leaves no placeholder job.

[ADR 0014](../adr/0014-one-quality-gate.md) records why one script owns the gate.

## Run the strict gate

Install the tools the enabled capabilities need. `mise install` reads `mise.toml`, which pins
Rust, the linters, the scanners and cosign, and for a web or mobile app also Node and corepack.
`scripts/rust-toolchain-pin.test.py` fails when a workflow, a Dockerfile or `engines` in a
`package.json` disagrees with that Node version. `quality.pin_fixtures` in `baukit.toml` lists the
folders of test fixtures that may name another version. Docker must run, because the PostgreSQL tests
are `#[ignore]` tests and the gate runs them. Then:

```sh
mise exec -- sh scripts/quality-gate.sh
```

The gate exits with status 2 before the first step when `node` or `corepack` is not the version in
`mise.toml`. `--plan`, `--step` and a product without these pins skip that check.

For the migration guard and the OpenAPI comparison, set `BAUKIT_BASE_REVISION` to the pull
request base. Without it the gate uses the merge base with `origin/main`, then `HEAD^`, then the
first commit.

Useful flags:

```sh
sh scripts/quality-gate.sh --list-steps          # name lane deps always|selected tags
sh scripts/quality-gate.sh --plan                # print the selection, run nothing
sh scripts/quality-gate.sh --affected origin/main
sh scripts/quality-gate.sh --tier release        # also the steps [quality.tiers] keeps out of a full run
sh scripts/quality-gate.sh --only rust-clippy   # one step through the gate; the pass is cached
sh scripts/quality-gate.sh --step rust-clippy   # one step, no locks and no result cache
```

`--only NAME[,NAME...]` also runs the steps the named ones list as `after`, and its pass counts for
the next full or affected run on the same inputs. `--step` is what the gate and CI call per step.

Each lane writes its log and the timing table under the gate's output directory. The product copy
of the gate guide, `docs/quality-gate.md`, rendered from
`templates/common/__strict__/docs/quality-gate.md`, lists every step and cache.

On a clean tree the gate skips a step that already passed on the same inputs and prints
`cached (passed at <sha>, <age>)`. A pass in an affected run counts for a full run on the same
inputs. The key holds the host tool versions from `[quality.cache.probes]`, so passes do not
expire. List steps that read data from outside the repository, such as `secret-scan` and `osv`,
under `[quality.cache] never`. The run prints how many steps came from the cache and writes
`cache-stats.json` next to the lane logs. The cache is off in CI and with
`BAUKIT_GATE_CACHE=off`. `baukit doctor` requires `scripts/gate_results.py` and its test.

## Step counts

Every step ends with `gate: <step> checked N, skipped M` and what it counted. A step that checked
nothing, or that reports no count, fails. The number comes from the tool's own report where it has one,
such as a JUnit file, and from the files it gets otherwise. A step that cannot count, such as an
install, says so, and the gate lists those steps at the end. A cached step shows the counts of the run
that passed. `timings.json` holds them for every step.

`[quality.allow_empty]` in `baukit.toml` names the steps that may check nothing, each with the reason.
A run that has nothing to do, such as `--affected` on a change no spec depends on, passes with its
reason and needs no entry. Your own steps report through `count`. See
[the migration guide](../migrations/gate-step-counts.md#report-a-count-from-your-own-steps).

## Test inventory

The step `test-inventory` maps every test file to the step that runs it and fails on an orphan. That covers
Rust tests behind a feature or `#[ignore]`, Vitest, Jest and Playwright files, `node --test` scripts, Python
and shell tests, and test files of promtool, Kyverno and ast-grep. `scripts/test-inventory.toml` holds the
template's entries and `scripts/test-inventory.local.toml` yours. `python3 scripts/test-inventory.py --list`
prints each file with its step. See
[the migration guide](../migrations/test-inventory.md#describe-your-own-test-files).

## Lanes

Lanes run in parallel and split `BAUKIT_GATE_CORES` between them. A sample from a strict product
with a backend and web app:

| Lane | Steps |
| --- | --- |
| fast | openapi, rust-fmt, migrations, scripts-tests, test-inventory, markdown-links, preflight, baukit-doctor, baukit-check, models, models-inductive, workflow-lint, secret-scan, osv, cargo-deny, deploy-values, python-lint, shell-lint, metric-names, spec-purposes |
| backend | rust-clippy, rust-msrv, rust-tests, rust-doctests, deploy-config, model-traces |
| fuzz | the fuzz targets |
| images | builds the backend images and starts the API image until `/readyz` answers 200, when the Dockerfile, the lockfile, a `.dockerignore`, a file copied from outside `backend/` or a file that `include_str!` names changed |
| web | web-install, web-build, web-lint, web-unit, web-service-worker, playwright, webkit-repeats |
| lint-audit | ts-format, ts-unused, ts-duplicates, lint-audit |

A mobile product adds the mobile lane. Its `maestro-lint` and `native-lint` steps check the Maestro
flows and the product's own Kotlin code before the emulators boot, and `native-unit` runs the JVM unit
tests of its Expo modules under `mobile/modules/<name>/android/src/test`. `--list-steps` on your product is the real
list. `baukit doctor` fails when it lacks a template step for a declared capability. A changed Maestro flow
runs only the steps that read flows, through
[`affected_replaces`](manifest.md#globs-that-replace-wider-ones).

`baukit-check` runs every `baukit check` rule. The [CLI reference](cli.md#baukit-check) lists
them, and [Settings of `baukit check`](check-settings.md) lists the keys of `baukit-check.toml`.

`deploy-config` renders each overlay and runs every product binary in it with `--check-config` and
placeholder secrets. `deploy/config-check.toml` replaces a placeholder that has the wrong format.
Like `deploy-values`, it follows `spec.chartRef` of a HelmRelease to its OCIRepository. Both steps fail for
an overlay whose HelmRelease installs another chart than `baukit-app`. With `released_by = "external"`
under `[gitops]`, an overlay without a HelmRelease passes.
`model-traces` runs [`baukit models verify`](cli.md#baukit-models-verify). `images` starts the API image with
the settings in `backend/image-smoke.env`, when that file exists. A value with `redis://127.0.0.1:6379`
starts a Redis beside it, and `@DATABASE_URL@` in a value becomes the URL of the test database, for an API with a
second database setting. `images` and `rust-tests` run the image that the `postgres` service of your
`compose.yaml` names, so a product with database extensions changes the image there.
`keycloak-browser` exists in products with a backend and `--auth oidc`. It tests the sign-in page in Chromium
and WebKit against each supported Keycloak. The browsers run in a container in the network of their Keycloak, so the
step needs Docker but no installed browser. A change to the theme, `compose.yaml` or the runner selects it, and
`--tier release` always runs it. Checks of the product go into `scripts/keycloak-theme.local.browser.mjs`.

## Tune the gate

The keys live in `baukit.toml`. The [manifest reference](manifest.md#quality) gives types and
defaults.

- `[quality.affected]` maps globs to the lanes or steps `--affected` selects. `quality.shared`
  lists paths that force the full gate.
- `[quality.tiers] release_only` lists slow steps the default full run skips unless a path changed
  since the merge base with `origin/main` selects them. `--tier release` runs them, and `--plan`
  prints each skipped step with the reason. Run the release tier before a tag. `release_run_only`
  lists those of them that no change brings into another run.
- `[quality.gate_budget_minutes]` sets the `full` and `affected` budgets. Going over prints a
  warning.
- `[gate] compiler-cache = true` builds Rust through kache when it is installed.
  `--no-compiler-cache` runs the gate without it, for a nightly run that a wrong cache hit cannot
  pass. `[gate] nextest-threads` sets how many Rust tests run at once, 8 by default.
- `[gate.remote.STEP]` lets a step run on another host over SSH while yours is busy. The hosts are in
  a file outside the repository. `docs/gate-remote-hosts.md` in a strict product has an example.
- `[gate.worker-caps]` caps a worker variable. `E2E_WORKERS` is capped at 4 without an entry.
- `quality.light` marks lanes that take no core share. `[quality.resources]` and its shared
  and creator variants lock host resources across concurrent gates when `BAUKIT_GATE_LOCK_DIR`
  is set. `docs/gate-shared-host.md` in a strict product describes them and the load limits.
- `[quality.disk]` sets the free-disk floor the gate checks before it starts.

Product-only steps go in `scripts/quality-gate.local.sh`, which defines `local_steps` and a
`step_<name>` function per step. The template never overwrites that file. A function named after a
template step replaces it, and `[quality.waits_for]` adds steps it starts after.

The workflows have no local file. They call two composite actions when the product has them:
`.github/actions/product-setup` after checkout in every job of `ci.yml`, `nightly.yml`, `native.yml`
and `ui-explore.yml` that builds product code, and `.github/actions/product-artifacts` at the end of the
strict job in `ci.yml`. The first gets one secret,
`PRODUCT_SETUP_KEY`, as its input `key`, and must pass when it is empty, as on a pull request from
a fork. `docs/quality-gate.md` in a strict product describes every extension point.

## Build an archive of a commit

`git archive` gives every file the time of the commit. Cargo compares file times. If the target directory is newer
than the commit, Cargo takes changed files for unchanged and runs the old build. When you unpack a commit beside a
warm target directory, for example on another host, set the time yourself:

```sh
git archive --mtime=now HEAD | tar x -C <directory>
```

The gate's remote steps build in a Git checkout and don't need this.

## Coverage and thresholds

The backend coverage step builds the test binaries with the environment of `cargo llvm-cov show-env`,
then runs `cargo nextest run --run-ignored all` and fails below `quality.backend_coverage_lines`. It
writes HTML and LCOV under `backend/target/llvm-cov/`, and CI uploads both. The instrumented build has
its own folder, `backend/target/llvm-cov-target`, so `cargo build` never links instrumented crates into the
binaries that you or a QA script start. The step runs the tests
against one PostgreSQL container that it starts once the build is done and removes, and
each `baukit-test` PostgreSQL fixture gets its own database there unless it calls
`with_own_container()`. `quality.critical_paths` names Playwright specs the gate repeats
`quality.webkit_repeats` times on WebKit, through `quality.webkit_config` when they need a running
stack. With 2 or more repeats and no `webkit_config`, the `playwright` step runs the repeats and records the
number of tests; `webkit-repeats` runs them itself unless that record comes from the same gate run.
Its cached pass then counts only together with that `playwright` pass.
`quality.full_stack_e2e = true` adds the `full-stack-e2e` step, which runs your
`scripts/full-stack-e2e.sh` after `web-install` and counts the tests of its Playwright JSON report.
`scripts/stack_ports.py` gives such a script the ports that Docker chose for its containers and free
ports for its processes on the host.

Observability checks run only when `deploy/observability/product-metrics.txt` exists. A
production image builds only when `backend/Dockerfile` exists. With `capabilities.pwa = true`, the
app that serves the worker, web or else mobile, must provide `build:sw:check`.

The `markdown-links` step runs `scripts/check-markdown-links.py` over the product's Markdown and
fails on a relative link to a missing file or heading.

## OpenAPI compatibility

`quality.openapi_compatibility` compares `openapi.schema` with its copy at the base revision and
lists every change that can break a client. It needs the strict profile and a backend.

| Value | Effect |
| --- | --- |
| `off` | Default. The gate skips the comparison. |
| `report` | The gate prints each break and continues. Use it until the product has live clients. |
| `enforce` | The gate fails on any break that is not accepted. |

The gate runs baukit's `scripts/check-openapi-compatibility.py` after the drift test. A path
dependency runs it from that checkout. Otherwise the gate clones the baukit tag the product was
generated from. When the base revision has no schema yet, the script prints `skipped` and passes.
To run it directly:

```sh
python3 path/to/baukit/scripts/check-openapi-compatibility.py \
  --base-revision origin/main --current backend/openapi.json --path-prefix /v1/
```

Each finding is a rule ID, a location such as
`GET /v1/items response 200 application/json $[].tags`, and a message. A request schema breaks
when it rejects a value it used to accept. A response schema breaks when it may return a value an
old client does not expect, so a new response enum value counts. Removed properties and changed
types break both ways. When the script cannot decide, as with a reordered `oneOf`, it reports.
Additive changes pass.

Record an intentional break in `docs/openapi-accepted-breaks.json`:

```json
{
  "accepted": [
    {
      "rule": "property-removed",
      "location": "GET /v1/items response 200 application/json $[].legacyName",
      "reason": "No client reads legacyName; removed before launch."
    }
  ]
}
```

Copy `rule` and `location` from the report. Each entry needs a reason, and an unknown rule fails
the run. A stale entry prints a note. Delete it once the base revision has the change.

## Product docs

`baukit check docs` holds a product's `docs/` to the rules baukit's own docs follow. A product
keeps its README, `CLAUDE.md` and `AGENTS.md`, ADRs, the threat model, one runbook per alert,
incident response, user and feature guides, API notes that OpenAPI cannot express, compliance
statements, the changelog, `docs/architecture.md` and the `docs/README.md` index. It deletes
finished plans, audits, upgrade and adoption trackers, catalogs that state counts, hand-written REST
references and agent session notes.

A plan lives in `docs/plans/<slug>.md` while it has open items. It links an issue and has an end date at most
60 days away, and no code reads it, so deleting it breaks nothing. The rule fails when the date passes and once
every item is `[x]` or `[-]`. Everywhere else the rule finds trackers by name, by folder and by what they hold,
such as a status column or a list of commit hashes. [Product docs](cli.md#product-docs) lists every failure,
and [docs waivers](cli.md#docs-waivers) shows how to accept one.

`docs_policy = "enforce"` under `[quality]` in `baukit.toml` adds the rule to the gate's `baukit-check` step and
to CI. `baukit new` sets it. A product without the key keeps its gate, so clean up first and then turn it on:

```sh
baukit check docs
```


The pairing of alerts and runbooks is not part of this rule. The strict gate's `metric-names` step
runs `check-metric-names.py --runbooks docs/runbooks --require-used`, which fails on an alert
without a runbook file and on a runbook no alert names.

The `baukit-docs` agent skill walks an existing product through the cleanup.

## Read a failure

Start at the first failed step in the summary, then open its lane log. A red step is never
unrelated until you have read its output. Fix the cause, then rerun only that step with
`--only NAME`, and finish with `--affected` against the base. Do not lower a threshold, add a
suppression without a reason, or raise a `baukit-check.toml` limit to get green. `baukit check`
rejects most of those. When a `baukit check` finding is false,
[show why and waive that one finding](check-settings.md#when-a-finding-is-false). The `baukit-quality-gates` agent skill walks through common failures.

## Reference

- `templates/common/__strict__/docs/quality-gate.md`
- `templates/common/__strict__/docs/gate-shared-host.md`
- `templates/common/__strict__/scripts/gate.py`
- [`docs/platform/native-quality-gates.md`](../platform/native-quality-gates.md)
- [`lint/README.md`](../../lint/README.md)
- [The baukit CLI](cli.md)
- [Settings of `baukit check`](check-settings.md)
- [`baukit.toml` reference](manifest.md)
- [ADR 0014: one quality gate](../adr/0014-one-quality-gate.md)
- [ADR 0027: verification strategy](../adr/0027-verification-strategy.md)
- [ADR 0013: code rules enforced by baukit check](../adr/0013-code-rules-enforced-by-baukit-check.md)
