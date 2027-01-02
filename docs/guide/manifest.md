# Configure a product with baukit.toml

`baukit.toml` at the product root records what `baukit new` generated and how the product wants
its gate, ports, images and deployment set up. This page lists every section and key that
`cli/src/manifest.rs` parses, with its type, its default and what reads it. Read it before you edit
the manifest by hand.

Three readers use the file:

- `baukit new` reads an existing manifest when you re-render with `--force` or `--into-existing`.
- `baukit doctor` and `baukit generate` read it on every run.
- The strict gate runner, `scripts/gate.py`, reads the `[quality]` and `[gate]` keys it needs.

`baukit new` writes the manifest once. Later renders keep it byte for byte, so changes after
generation are yours to make. Run `baukit doctor` after each edit.

## A generated manifest

`baukit new docscheck --backend --web --quality strict` writes:

```toml
schema_version = 1
template_version = "0.31.0"

[app]
name = "docscheck"

[quality]
profile = "strict"
backend_coverage_lines = 70
critical_paths = []
webkit_repeats = 3
full_stack_e2e = false
openapi_compatibility = "off"
docs_policy = "enforce"
shared = []

[quality.gate_budget_minutes]
full = 10
affected = 5

[quality.affected]
"backend/crates/**" = ["backend", "fuzz"]
"web/src/**" = ["web"]
"docs/**" = []

[capabilities]
analytics = "posthog"
backend = true
worker = false
mobile = false
web = true
pwa = false

[dependencies.baukit]
source = "registry"
version = "0.31.0"

[openapi]
schema = "backend/openapi.json"
consumers = ["generated/openapi.d.ts"]

[gitops]
domain = "lab.example.com"
registry = "ghcr.io/example"

# Recovery objectives for the product database. `baukit check` requires them for a backend,
# and docs/runbooks/disaster-recovery.md says how a restore drill proves them.
[continuity]
rto = "4h"
rpo = "15m"
```

The real `[quality.affected]` table has more globs. The templates are `templates/*/baukit.toml`,
and `cli/src/generate/manifest_source.rs` merges them.

## Top-level keys

| Key | Type | Default | Read by |
| --- | --- | --- | --- |
| `schema_version` | integer | required | doctor, which fails unless it is `1`. |
| `template_version` | string | required | doctor, which fails unless it equals the CLI version. |
| `port_offset` | integer | `0` | `new` and doctor. Added to the default service ports. `new` omits it when 0. |

## `[app]`

| Key | Type | Default | Read by |
| --- | --- | --- | --- |
| `name` | string | required | Every command. Crate names, env prefixes, image names and the realm come from it. |

## `[capabilities]`

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `backend`, `mobile`, `web` | bool | required | The generated apps. |
| `worker`, `pwa`, `mcp`, `platform` | bool | `false` | The matching `baukit new` flags. |
| `auth` | `"oidc"`, `"clerk"` or `"workos"` | unset | The auth provider. |
| `analytics` | `"posthog"` or `"none"` | `"none"` | `"posthog"` makes doctor require `@baukit/analytics-posthog-native` in mobile. New products get `"posthog"`. |

Doctor rejects the same combinations `baukit new` does, such as `mcp` without `auth`.

## `[dependencies.baukit]`

Where the product gets baukit crates and packages. `source` picks the shape:

| `source` | Other keys | Written by |
| --- | --- | --- |
| `"registry"` | `version` | `baukit new` without `--baukit-path`. Doctor checks every crates.io and npm pin against `version`. |
| `"path"` | `path` | `baukit new --baukit-path`. Doctor checks that `path` holds `crates/baukit-config`. |
| `"git"` | `git`, `tag` | Older products only. Doctor checks the SSH agent and the tag. |

## `[openapi]`

| Key | Type | Default | Read by |
| --- | --- | --- | --- |
| `schema` | string | required | doctor, `generate openapi-client`, the gate. The committed OpenAPI document. |
| `consumers` | list of strings | `[]` | `generate openapi-client`, `scripts/openapi-client.sh`, the gate. Each committed TypeScript declaration. |
| `typescript` | string | unset | Older single-consumer form, used when `consumers` is empty. |
| `breaking_waivers` | list of tables | `[]` | `make contract-breaking`. Each entry accepts one oasdiff breaking change and needs `id` (the oasdiff rule, such as `response-required-property-removed`), `operation` (`GET /items`), a non-empty `reason` and `date` (`YYYY-MM-DD`). `baukit` refuses an entry that lacks one. |

`make contract-breaking` compares `schema` with the same file at the newest `v*` tag below `HEAD`,
using oasdiff 1.43.0, which it downloads into `.tools/` on first use. Without a tag it compares with
the merge base with `origin/main`, or with the first parent when `origin/main` already has `HEAD`. While the product version is
0.x and `[release] live` is unset, it lists the breaking changes and passes. From 1.0, or once
`live` is set, every breaking change without a matching waiver fails it:

```toml
[openapi]
schema = "backend/openapi.json"
breaking_waivers = [
  { id = "response-required-property-removed", operation = "GET /items", reason = "the web client stopped reading name in 0.4", date = "2026-12-11" },
]
```

## `[quality]`

`profile` and the thresholds apply to both profiles. The gate keys apply only in strict products.
The [quality gates guide](quality-gates.md) explains how the gate uses them.

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `profile` | `"standard"` or `"strict"` | `"standard"` | Set by `--quality`. |
| `backend_coverage_lines` | integer 1 to 100 | `70` | Line coverage floor of the backend tests. |
| `critical_paths` | list of strings | `[]` | `e2e/tests/*.spec.ts` paths under `web/`, repeated on WebKit. With an empty list the gate shows `webkit-repeats` as `not tested`. Needs `web`. |
| `webkit_repeats` | integer above 0 | `3` | Repeats per critical path. |
| `webkit_config` | string | `e2e/playwright.config.ts` | `e2e/*.config.ts` Playwright config under `web/` that `webkit-repeats` runs. When set, the step runs on the host network and the config starts its own stack. Needs `web`. |
| `full_stack_e2e` | bool | `false` | Runs `scripts/full-stack-e2e.sh`, which must exist. |
| `openapi_compatibility` | `"off"`, `"report"` or `"enforce"` | `"off"` | Compares the schema with the base revision. Needs strict and a backend. |
| `docs_policy` | `"off"` or `"enforce"` | `"off"`; `baukit new` writes `"enforce"` | Adds `baukit check docs` to the gate and to CI. |
| `android_emulator_port` | even integer 5556 to 5810 | picked from the name | First emulator console port. Mobile only. |
| `android_emulators` | integer 1 to 4 | `2` | Emulators the gate boots. Mobile only. |
| `android_wifi` | bool | `false` | Gives each emulator its own Wi-Fi network. Mobile only. |
| `android_engine` | `"google"` or `"apksim"` | `"google"` | Program that plays the Android device of the QA targets and the gate. `apksim` runs the app in a container and needs Docker on Linux. Flows with the tag `google-only` still run on Google's emulator. Build its image once per host with `bash mobile/scripts/qa/android-apksim-image.sh build`. `make <target> ANDROID_ENGINE=<name>` and the variable `BAUKIT_QA_ANDROID_ENGINE` win over it, in that order. Mobile only. |
| `shared` | list of globs | `[]` | Extra paths whose change runs the full gate. |
| `affected_replaces` | list of globs from `[quality.affected]` | `[]`; `baukit new` writes `mobile/.maestro/**` with mobile | Globs that replace the wider ones instead of adding to them. |
| `shell_lint_exclude` | list of globs | `[]` | Shell scripts `repo-lint.sh shell-lint` skips in a Git checkout. Applies to both profiles. |
| `pin_fixtures` | list of folders | `[]` | Test fixtures `scripts/rust-toolchain-pin.test.py` does not compare with the versions of the product, such as `backend/tests/fixtures/old-app`. The check fails for a folder that does not exist, or that names no Node or corepack version and holds no broken `package.json`. Applies to both profiles. |
| `light` | list of lane or step names | `[]` | Lanes or steps that take no core share. |
| `waits_for` | table of name to list | gate default | Read by `scripts/gate.py` only. Lanes or steps a step starts after. |
| `disk` | table | `floor_gb = 40` | Read by `scripts/gate.py` only. `floor_gb` and `[quality.disk.step_floor_gb]`. |
| `jobserver` | bool | `false` | Read by `scripts/gate.py` only. Shares one cargo jobserver FIFO across steps; `BAUKIT_GATE_JOBSERVER=on` sets it for one run. |
| `emulator_steps` | list of step names | `[]` | Read by `scripts/gate.py` only. Steps that boot emulators, on top of `android-boot` and `android-e2e`. Other steps do not get the emulator settings, such as `BAUKIT_QA_ANDROID_EMULATORS`. |
| `emulator_cores` | integer above 0 | 2 per emulator | Read by `scripts/gate.py` only. Cores an emulator step waits for. The gate holds them back as soon as only steps with a median of up to 120 s are left before the emulator step. Until the emulator step asks for them, steps as short may use them. `BAUKIT_GATE_EMULATOR_CORES` overrides it. |
| `min_cores` | table of step name to integer | `{}` | Read by `scripts/gate.py` only. Cores a step waits for before it starts. |
| `max_cores` | table of step name to integer | gate default for device and browser steps | Read by `scripts/gate.py` only. Most worker cores a step gets; its `step_costs` cores come on top. Must not be below the step's `min_cores`. `--plan` marks each default. A browser worker takes two cores, so `playwright = 6` starts 3. |

`baukit new` writes `android_emulator_port` from a hash of the product name into one of the 16
blocks of 8 ports from 5556 to 5683. Doctor rejects a range that runs past its block.

#### Globs that replace wider ones

The steps of every matching glob in `[quality.affected]` add up, so a file under `mobile/.maestro/`
would also run every step of `mobile/**`. A glob in `affected_replaces` drops the wider globs that
contain it, for `--affected` and for the keys of the result cache. Its entry then has to name every
step that reads its files. A narrower glob still adds its steps:

```toml
[quality]
affected_replaces = ["mobile/.maestro/**"]

[quality.affected]
"mobile/**" = ["mobile"]
"mobile/.maestro/**" = ["android-build", "android-e2e", "maestro-lint"]
"mobile/.maestro/screens*" = ["mobile"]
"mobile/.maestro/navigation-back*" = ["mobile"]
```

A changed `smoke.yaml` runs the three named steps and `android-boot`. A changed `screens.yaml` runs
the whole mobile lane. The steps that run on every change, such as `mobile-typecheck`, run for both.

The gate step `test-inventory` fails when a test or script names the folder and the entry leaves out
the step that runs it. It follows the paths, package scripts and imports in a step's code. It misses a
path that code builds without the folder's name, an import whose target is known only at run time, and
files that a tool searches by itself. It prints a file that names the folder when no step leads to it.
Add the missing step to the entry. When the file reads nothing in the folder, for example because the
test writes its own flows, put it into `scripts/test-inventory.local.toml`:

```toml
[[not_read]]
files = ["mobile/scripts/flows.test.mjs"]
reason = "writes flows of its own into a temporary folder"
```

### `[quality.gate_budget_minutes]`

| Key | Type | Default |
| --- | --- | --- |
| `full` | integer above 0 | `10` |
| `affected` | integer above 0 | `5` |

The gate prints a warning over budget and never fails on it.

### `[quality.mutants_budget_seconds]`

| Key | Type | Default |
| --- | --- | --- |
| `build` | integer above 0 | `900` |
| `first_run` | integer above 0 | `300` |
| `later` | integer above 0 | `60` |

The seconds the `mutants` step may use. It first builds the unmutated tests for up to `build` seconds.
The next run goes on with a build that took longer. Then it tests mutants: for `first_run` seconds
until a run has tested one, for `later` seconds after that. A later run that has tested none by then
goes on for up to `first_run` seconds. The check of the caught mutants without them may take up to
`first_run` seconds more. `later` is also the limit for the estimate from a nightly full
run. The step skips the unmutated tests.

All checkouts of a product on a host share the build, in `~/.cache/baukit/mutants/<app>`, or below
`$XDG_CACHE_HOME` when it is set. So a gate in a new worktree starts from the build of the last one. The
folders of all products together take at most 20 GB. `BAUKIT_MUTANTS_CACHE_GB` in the environment sets
another limit. One build takes 8 to 13 GB, and about 4 to 7 GB with sccache or kache, which turn
incremental compilation off. So 20 GB hold one to four products. On a host for more, set the limit to
the sum of their builds, or each gate may start with a first build. A run that needs more empties the
folders of the products that ran longest ago, but never one that a run uses. With
`BAUKIT_MUTANTS_TARGET_DIR` or `BAUKIT_MUTANTS_USE_WORKSPACE_TARGET` the build stays in the directory
these name.

A run that tests no mutant is not a pass. The gate shows the step as `not tested`, repeats the reason
in its last lines and stores no result. The reasons are:

- The build did not finish in time, but finished at least one more crate. The next run goes on there.
- The build finished no crate at all, so `build` is too short for this computer. The second such run in
  a row fails. `python3 scripts/mutants.py build` finishes the build without a limit.
- The build is done, but no mutant got a verdict in time. This counts for the same row of two. A mutant
  that does not compile is no verdict, and the message says how many there were.
- Another gate of the product runs mutants on this host.
- The disk has less space than the build needs.
- None of the mutants that were left compiles.
- The step left the mutants to the nightly run, because the estimate is over `later`, or because the
  unmutated tests take at least `first_run` by the time that `make mutants-diff` or the nightly run
  stored. Raise `first_run` above that time.

The three defaults come from a backend with 25,000 mutants, on 4 build jobs of a busy computer with 16 cores.
`build` is over twice the 400 seconds of its first build. A mutant there takes 58 to 77 seconds, nearly
all of it for the build. So `first_run` holds four of them, and `later` holds one. The check without the
mutants took 62 seconds before the whole suite started, and `first_run` is over four times that. On a
slower computer or in a larger workspace, set `build` to twice the time of `python3 scripts/mutants.py
build` in an empty folder, and `first_run` to at least four times the seconds of one mutant.

`baukit doctor` and `scripts/mutants.py` reject an unknown key and a value that is no integer above 0.

### `mutants_first` under `[quality]`

Files whose mutants a budgeted `mutants` run tests after the changed lines and before the rest of the
workspace, in this order. An array of paths from the repository root, empty by default.

```toml
[quality]
mutants_first = ["backend/crates/app-domain/src/pricing.rs"]
```

`baukit doctor` and `scripts/mutants.py` reject a path that is no file under `backend/`.

### `[quality.mutants_fixtures]`

Servers the test runs of the `mutants` step and of `make mutants` share, one key per server, with
its holder command as an array of strings. No entry by default.

```toml
[quality.mutants_fixtures]
keycloak = ["python3", "backend/tests/support/fixtures.py", "keycloak"]
```

The command runs from the repository root before the first test run. It prints `NAME=VALUE` lines
and then an empty line, keeps its server until its stdin closes, and then removes it. Every test run
gets those variables. The server start counts against the step's budget.

`baukit doctor` rejects an entry that is no array of strings or names no program. It does not run the
command and does not look for the program on `PATH`.

### `[quality.lane_budget_seconds]`

| Key | Type | Default |
| --- | --- | --- |
| `full` | integer above 0 | none |
| `affected` | integer above 0 | none |
| `enforce` | boolean | `false` |

A lane that runs longer than the budget for the run's mode gets a warning next to the gate budget
line. With `enforce = true` the gate also fails and lists `lane budget` among the failed lanes.

### `[quality.allow_empty]`

Maps a gate step to the reason why it may check nothing. Any other step that counts zero fails. The gate
and `baukit doctor` reject a name that is no step and an empty reason.

```toml
[quality.allow_empty]
models = "no model under models/ yet"
```

### `[quality.step_costs]`

One table per step, read by `scripts/gate.py` only, for work that runs outside the step's own
workers: containers, clusters, emulators, a JVM or a solver.

| Key | Type | Default |
| --- | --- | --- |
| `cores` | integer, 0 or more | `0` |
| `memory_gb` | number, 0 or more | `0` |

The gate starts the step once its worker share fits and then charges `cores` as debt: the free
count may go below zero, and later steps wait until the step ends and repays it. The grant in the `started with N cores` line
includes the cost: a step with a 4-core share and `cores = 6` starts with 10 and gets 4 workers. An
emulator step's share is at least `emulator_cores`, so with no cost it starts with that many. It counts `memory_gb`
against `MemAvailable` when admitting steps during the step's first five minutes. Doctor rejects a
step name the gate does not list, a negative value and a light step. Without the table nothing is
charged.

### `[quality.tiers]`

| Key | Type | Default |
| --- | --- | --- |
| `release_only` | list of step names | `[]` |
| `release_run_only` | list of step names from `release_only` | `[]` |

Read by `scripts/gate.py`. The default full tier runs a listed step only when a path changed since
the merge base with `origin/main` selects it through `[quality.affected]`, when a change forces the
full gate, or when there is no merge base. `--tier release` runs it always. A step that
`release_run_only` also lists runs in no other tier and not with `--affected`, whatever changed.
Doctor rejects a name the gate does not list and a `release_run_only` name that `release_only` does
not list, and the gate rejects a step whose mode is not `selected`. A new product with a backend and
`--auth oidc` starts with `release_only = ["keycloak-browser"]`.

### `[quality.affected]`

Maps a relative glob to the lanes, steps or `playwright:@tag` tokens a change to it selects in
`--affected` runs. An empty list selects only the fast checks. Doctor rejects absolute globs,
globs with `..`, and names the product's gate does not list.

### `[quality.resources]`, `[quality.shared_resources]` and `[quality.creator_resources]`

Each maps a host resource name, such as `android` or `docker-network`, to the lanes or steps that
lock it while `BAUKIT_GATE_LOCK_DIR` is set. `resources` locks exclusively, `shared_resources`
lets holders share with each other, and `creator_resources` lets creators share with each other
but not with shared holders. A step named in more than one table takes the resource exclusively.

### `[quality.ci]`

Settings the generated `.github/workflows/ci.yml` quality job takes. `baukit new` reads them from
an existing manifest when it re-renders.

| Key | Type | Default |
| --- | --- | --- |
| `timeout_minutes` | integer 1 to 360 | `90` |
| `env` | table of `UPPER_SNAKE` name to string | `{}` |

A `PLAYWRIGHT_BROWSERS_PATH` in `env` must be an absolute path or start with a GitHub expression,
such as `${{ github.workspace }}/web/.playwright-browsers`. Without it, the job installs the browsers
in `~/.cache/ms-playwright`, where the gate looks for them.

### `[quality.cache]`

Settings for `scripts/gate_results.py`, the strict gate's result cache. `docs/quality-gate.md` in a
generated product describes when it skips a step.

| Key | Type | Default |
| --- | --- | --- |
| `never` | list of step names | `[]` |
| `scoped` | list of step names | `[]` |
| `probes` | table of probe name to shell command | Python, rustc, cargo, nightly rustc, node, corepack, Docker, Android SDK |
| `step_probes` | table of step name to list of probe names | `{}` |
| `opt_in_probes` | list of probe names | `[]` |
| `image_inputs` | list of globs | unset |

`never` lists steps that always run because they read data outside the tree. `baukit new` writes
`secret-scan` and `osv`, plus `cargo-deny` and `migrations` when the product has a backend.
`scoped` adds steps that narrow their work in an affected run to the gate's own list, so their key
holds the mode, base, tokens and Rust packages. `probes` replaces the default host tool probes,
whose output goes into the key; passes do not expire. `step_probes` limits a step to the probes it
runs. A probe in `opt_in_probes` goes only into the keys of the steps whose `step_probes` name it,
so a step that reads something outside the tree, such as a release tag, keys on it without
invalidating every other step. Doctor rejects a step name the product's gate does not list and a
probe name `probes` does not define.

The key of the step `images` holds only the files that `scripts/backend-image-inputs.py --list`
prints, plus the files that force a full gate and those whose globs name `images`. When a script of
the product replaces `step_images`, the key holds every tracked file until `image_inputs` names the
files that step reads on top of the list, such as the settings of a scanner. An empty list says that
it reads no others.

The same holds when the Dockerfile copies or mounts a path that matches no tracked file, such as a
folder that a script writes before the build and `.gitignore` excludes. The gate names the path. List
what the folder is made from, the script that writes it included. When git tracks part of a copied
folder, the gate counts only that part and does not notice the rest, so list the origin of the rest
too. The step itself looks only at tracked files when it compares with the base revision, and prints
each path that it did not check.

#### Cached passes that age

A pass does not expire, so a step whose result changes with time needs a probe that changes with
time. The generated `images` step scans nothing and pins its base images by digest. A `step_images` of
your own that scans for vulnerabilities reads a database that gets new entries. Give its pass one day
with the date as a probe. `probes` replaces the default probes, so repeat the ones your steps need:

```toml
[quality.cache]
image_inputs = ["deploy/scan/**", "scripts/scan-images.sh"]
opt_in_probes = ["day"]

[quality.cache.probes]
day = "date -u +%F"
docker = "docker version"
python = "python3 --version"

[quality.cache.step_probes]
images = ["day", "docker", "python"]
```

With `images` in `never` the step runs in every gate instead.

### `[quality.admission]`

Settings for `scripts/gate_admission.py`. Before a heavy step of the strict gate leases a counted
resource or draws cores, it waits until the host is inside these limits, tightened by `band`.
`docs/gate-shared-host.md` in a strict product explains the settle window and how the defaults were
measured.

| Key | Type | Default |
| --- | --- | --- |
| `enabled` | boolean | `true` |
| `max_load_per_core` | number | `1.5` |
| `max_runnable_per_core` | number | `2.0` |
| `min_mem_available_percent` | number | `15` |
| `max_psi_some_avg10` | number | `40` |
| `band` | number below 1 | `0.2` |
| `settle_seconds` | number | `30` |
| `jitter_seconds` | number | `10` |
| `poll_seconds` | number above 0 | `5` |
| `max_wait_seconds` | number | `600` |

Doctor and the gate reject an unknown key and a negative number. After `max_wait_seconds` the step
starts anyway. The gate's own running steps count like any other load: their real use runs
past the cores they were granted, from Gradle daemons, emulators and cluster controllers.

### `[quality.admission.quiet_steps]`

Maps a gate step to the highest load per core at which it may start, for a step whose result depends
on how busy the host is, such as a check of CPU time per row. Only that step waits for the lower
load, at most `max_wait_seconds`.

```toml
[quality.admission.quiet_steps]
query-cost = 0.5
```

The value must be above 0 and below `max_load_per_core`. Doctor and the gate reject an unknown step
and a light step, which skips admission.

## `[gate]`

| Key | Type | Default | Read by |
| --- | --- | --- | --- |
| `compiler-cache` | boolean | `false` | The strict gate. Builds Rust through kache when it is installed, without incremental compilation. `--no-compiler-cache` turns it off for one run. |
| `nextest-threads` | integer | `8` | The strict gate. Tests nextest runs at once in `rust-tests`, as far as the host's memory allows. |

### `[gate.remote.STEP]`

Lets the strict gate run STEP on another host over SSH while this one is busy. The gate does so only
when a host file outside the repository lists a host.

| Key | Type | Default | Read by |
| --- | --- | --- | --- |
| `memory-gib` | integer | required | The strict gate. Memory limit of the step on the other host. |
| `shards` | integer | `1` | The strict gate. Hosts the step may spread over. |
| `prepare` | list of step names | the steps STEP starts after | The strict gate. Steps that run on the host first. A list without an install or build step that STEP starts after is refused. |
| `environment` | list of variable names | `[]` | The strict gate. Variables that go along. Names of secrets are refused. |
| `workers` | integer | the host's cores and memory | The strict gate. Most workers the step gets on a host. Caps every worker variable there, `CARGO_BUILD_JOBS` included. |

### `[gate.worker-caps]`

Caps one worker variable the strict gate exports. The gate uses the smaller of its share and the
cap. `E2E_WORKERS` is capped at 4 without an entry, and an entry replaces that cap. The gate starts one
browser worker for every two cores of the step. The keys are `BAUKIT_GATE_WORKERS`, `CARGO_BUILD_JOBS`, `NEXTEST_TEST_THREADS`,
`RUST_TEST_THREADS`, `VITEST_MAX_WORKERS`, `E2E_WORKERS`, `BAUKIT_QA_GRADLE_WORKERS` and
`BAUKIT_QA_NATIVE_JOBS`. Values are integers of at least 1. Reading the manifest fails on an
unknown key.

```toml
[gate.worker-caps]
E2E_WORKERS = 4
```

## `[auth]`

| Key | Type | Default | Read by |
| --- | --- | --- | --- |
| `login_theme` | string | `"baukit-accessible"` | `new` and doctor. The Keycloak login theme. |
| `mobile_client_id` | string | `"<app>-mobile"` | `new` and doctor. The mobile app's Keycloak client. |
| `mobile_redirect_path` | string | `"oauth"` | `new` and doctor. The path after `<scheme>://` in the mobile redirect URI. |
| `open_registration` | boolean | `false` | `new` and doctor. People may create an account in the Keycloak realm, and the sign-in screens offer it. Only for the `oidc` provider. |

Each string holds letters, digits, `.`, `_` and `-` and starts with a letter or digit. The redirect
path may hold several such segments separated by `/`.

## `[ports]`

`port_offset` shifts the service host ports. `[ports]` pins single ports instead. Host ports apply
to local URLs and `make dev`. Container ports apply to Compose and deployment values.

```toml
[ports]
api = { host = 17001, container = 8080, service = "backend" }
ops = { host = 17002, container = 9090, service = "backend" }
postgres = { host = 17003, container = 5432 }
keycloak = { host = 17004, container = 8080 }
web = { host = 5673 }
web_preview = { host = 4773 }
metro = { host = 8093 }
web_extra = [8082, 19006]
```

| Name | Shape | Default host port | Notes |
| --- | --- | --- | --- |
| `postgres` | mapping | 5432 plus offset | Container port must stay 5432. |
| `api` | mapping | 8080 plus offset | |
| `ops` | mapping | 9090 plus offset | |
| `keycloak` | mapping | 8081 plus offset | Container port must stay 8080. |
| `redis` | mapping | 6379 plus offset | Container port must stay 6379. |
| `fake_provider` | mapping | 18081 plus offset | |
| `web` | `{ host }` | Vite's 5173 | Vite dev port, Keycloak web origins, backend `authorized_parties`, the PKCE helper default. |
| `web_preview` | `{ host }` | Vite's 4173 | Vite preview port and the hermetic Playwright `E2E_WEB_PORT`. |
| `metro` | `{ host }` | Expo's choice | Adds `--port` to mobile scripts that start Expo. |
| `local_callback` | `{ host }` | 18890 | Loopback PKCE callback of the Clerk and WorkOS `<app>-local` client. |
| `web_extra` | list of ports | none | More browser origins doctor accepts. Needs `web`. Templates do not render it. |
| `keycloak_extra` | list of ports | none | More loopback Keycloak ports whose issuers doctor accepts. Templates do not render it. |

A mapping is `{ host, container, service }`. `container` and `service` are optional, and `service`
renames the Compose service. The dev-server names take only `host`, and `port_offset` never
shifts them. Every host port must differ from every other effective host port. Lists must not be
empty, hold 0 or repeat a port. Declaring `metro = { host = 8081 }` collides with the default
Keycloak port.

Doctor compares the container ports of `api` and `ops` with the ports the API listens on in
`compose.yaml`: `<APP>__HTTP__PORT` and `<APP>__OPS__PORT` of the service, else `http.port` and
`ops.port` in `config/local.toml`, else 8080 and 9090. A `container` value that differs needs the
setting on every service that runs the API.

Doctor checks only declared dev ports, and skips files the product removed:

- `web`: `web/vite.config.ts` sets `server.port`, the stack Playwright config and
  `scripts/pkce-login.py` use the same port, and Keycloak origins and backend
  `authorized_parties` accept only loopback origins on `web`, `web_preview`, `metro` and
  `web_extra` ports.
- `web_preview`: `web/e2e/playwright.config.ts` uses it as the `E2E_WEB_PORT` default.
- `metro`: every `expo start` or `expo run:*` script in `mobile/package.json` passes `--port`,
  and `adb reverse` lines and `RCT_METRO_PORT=` settings that name Metro agree.

The mobile QA scripts default PostgreSQL, Redis, the API, the ops listener and Keycloak to the
effective host port plus 10000, so offset 0 gives 15432, 16379, 18080, 19090 and 18081.
`BAUKIT_QA_*_PORT` variables and `mobile/scripts/qa/local.sh` still win.

To apply a port change to the files the template rendered, copy the updated manifest into an
empty directory, render there and copy the affected files back:

```sh
mkdir -p .port-render
cp baukit.toml .port-render/
baukit new my-product --backend --web --mobile --auth oidc \
  --into-existing --dir .port-render --skip-lockfiles
```

Use the product's own capability flags, and `--baukit-path` if it has a path dependency.

## `[platform]`

Present only with `capabilities.platform = true`, and doctor fails when the two disagree.

| Key | Type | Read by |
| --- | --- | --- |
| `migration` | string | `new` and doctor. The forward SQL migration that creates the platform tables. |

Hub URLs, secrets and tokens are runtime config, not manifest keys. See
[suites and the platform](suite-and-platform.md).

## `[postgres]`

| Key | Type | Default | Read by |
| --- | --- | --- | --- |
| `owner_create_role` | bool | `false` | `new` and doctor. Gives the migration owner `CREATEROLE`. |

Role names are global to a Postgres cluster, so doctor allows the flag only when every GitOps
overlay uses dedicated Postgres.

## `[release]`

| Key | Type | Default | Read by |
| --- | --- | --- | --- |
| `live` | bool | `false` | `baukit check docs`. Set it when real users depend on the product. From then on a `TODO(owner)` row in `docs/threat-model.md` fails the check. Also read by `baukit check data-inventory`, which then fails on the generated `account_deletion_url` and on a production link that is missing or the testing one, and by `make contract-breaking`, which then fails on unwaived breaking API changes. |

`baukit new` does not write the table. Add it by hand before the first release.

## `[proofs]`

### `[proofs.caps]`

The most proofs of each kind the `proofs` rule of `baukit check` lets a product keep. ADR 0027
explains why the caps exist.

| Key | Type | Default | Read by |
| --- | --- | --- | --- |
| `kani_harnesses` | integer | `8` | `baukit check proofs`. Kani harnesses under `backend/`. |
| `verus_twins` | integer | `2` | `baukit check proofs`. Files with a `verus!` block under `backend/`. |
| `fuzz_targets` | integer | `6` | `baukit check proofs`. `fuzz_target!` files under `backend/`. |
| `tla_models` | integer | `2` | `baukit check proofs`. Protocol models under `models/`. |
| `reason` | string | none | `baukit check proofs`. Required once any cap is above its default. |

The rule counts a TLA+ model per module that declares variables and does not extend or instance
another such module. A trace spec does not count, and a module that bundles several protocols counts
as the protocols it instances. A raised cap without a `reason` is an error, and the check prints
every raised cap with its reason as a note:

```toml
[proofs.caps]
tla_models = 6
reason = "six payment and sync protocols that share no state"
```

## `[continuity]`

Recovery objectives for the product database. `baukit new` writes the defaults below for a product
with a backend, and the `continuity` rule of `baukit check` fails a backend product without them.

| Key | Type | Default | Read by |
| --- | --- | --- | --- |
| `rto` | duration | `"4h"` | `baukit check` and doctor. The longest outage the product accepts. Must be longer than `0s`. |
| `rpo` | duration | `"15m"` | `baukit check` and doctor. The longest window of acknowledged writes the product accepts to lose. `"0s"` needs synchronous replication. |

A duration is a whole number and a unit of `s`, `m`, `h` or `d`, such as `"90m"`. The generated
`docs/runbooks/disaster-recovery.md` walks through failover and a restore from the CNPG backup and
says how to record the achieved values. The platform e2e suites `postgres-failover` and
`backup-restore` measure both values on every run and write them as a record that matches
`fixtures/continuity/result-v1.schema.json`.

## `[gitops]`

Written for every backend product. Read by `baukit new` and `baukit generate gitops` when they
render `deploy/gitops/`.

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `domain` | lowercase DNS name | `"lab.example.com"` | Testing serves `<app>-testing.<domain>`, production `<app>.<domain>`. |
| `registry` | lowercase registry path | `"ghcr.io/example"` | Images are `<registry>/<app>-<process>`. |
| `lab_registry` | lowercase registry path | unset | When set, overlays pull from it and the release copies each signed image there. |
| `identity_url` | https URL | `https://id.<domain>` | Keycloak base URL. |
| `realm` | lowercase name | the app name | Keycloak realm. |
| `released_by` | `"product"` or `"external"` | `"product"` | Which repository builds, signs and pins the images. Any other value is an error. |

With `released_by = "external"` the template has no release set: `deploy/gitops/`,
`deploy/cosign-signing-config.json`, the release and promote workflows, and the release, signing,
pin, VEX and provenance scripts with their tests. CI does not run those tests,
`baukit check template-files` does not require the files, and `baukit generate gitops` fails.
`scripts/docker.sh` stays. [Deploy a product](deploying.md#products-another-repository-releases)
has the steps for an existing product.

## `[doctor]`

Overrides for products whose layout moved away from the template. Every path is relative to the
product root and has no `..`.

| Key | Default |
| --- | --- |
| `backend_manifest` | `backend/Cargo.toml` |
| `backend_dockerfile` | `Dockerfile` next to `backend_manifest` |
| `backend_dockerignore` | `.dockerignore` next to `backend_manifest` |
| `migrations` | `backend/migrations` |
| `keycloak_realm`, `keycloak_policy`, `keycloak_reconcile` | found by content |
| `keycloak_policy_tool`, `keycloak_reconcile_tool` | found by content |
| `waive` | `[]` |

`waive` is a list of `{ path, reason }` for expected files the product covers another way. Doctor
prints the reason as a note. It fails on an empty reason, a duplicate path, a path that exists, or
a path that is not on the product's expected-file list.

```toml
[doctor]
waive = [{ path = "web/e2e/tests/qa-console.spec.ts", reason = "Every browser test uses the console fixture in web/e2e/tests/qa.ts" }]
```

### `[doctor.sources]`

Each key points one wiring check at one file. The file must still contain the wiring.

| Key | Doctor looks for |
| --- | --- |
| `backend_limits` | A shared limits check such as `check_measurement` |
| `worker_entry` | A `main` using `ProcessKind::Worker` |
| `worker_tests` | `WorkerRunner` or a PostgreSQL test database fixture |
| `auth_tests` | `check_auth_router_conformance` or `MockOidcServer` |
| `pkce_login` | `code_challenge` and `S256` in the optional login helper |
| `mobile_sign_in` | `signIn`, `signInWithOidc` or `login` in an app route that does not ask a signed-in person again with `freshLogin` |
| `mobile_auth` | `createExpoOidcClient`, `createNativeOidcClient` or `NativeOidcClient` |
| `mobile_auth_tests` | `signIn` or `signInWithOidc` in a test |
| `mobile_local_data` | `ScopedPersistenceRegistryStore` |
| `mobile_persistence` | `ScopedPersistenceLifecycle` |
| `web_api` | `traceparentProvider: telemetry.traceparentProvider` in the web API client |
| `keycloak_policy_tests` | unittest coverage of `validate_realm` |
| `keycloak_reconcile_tests` | unittest coverage of `load_reconcile_config`, `validate_inputs` or `RealmReconciler` |
| `mcp_router`, `mcp_config`, `mcp_tools`, `mcp_drift` | The remote MCP router, config, tool registration and drift test |

## `[backend.image]`

`baukit generate dockerfile` renders `backend/Dockerfile` from this table, and doctor fails when
the committed file differs. Without the table the Dockerfile builds `api` and `migrate` from
`<app>-bin`, plus `worker` when `capabilities.worker` is true. Each binary gets its own distroless
stage with entrypoint `/app/<binary>`, so `docker build --target api` picks one. The `migrate`
stage also holds the migrations and the bin crate's `Cargo.toml` at their compile-time paths.

| Key | Default | Meaning |
| --- | --- | --- |
| `binaries` | from capabilities | Replaces the default binary list. |
| `bin_crate` | `"<app>-bin"` | The Cargo package that builds the binaries. |
| `backend_context` | `"."` | Default of the `BACKEND_CONTEXT` build arg. `"backend"` for a repository-root context. |
| `cargo_build_jobs` | unset | Default of `ARG CARGO_BUILD_JOBS`. |
| `target_cache_prefix` | unset | `scripts/setup.sh` writes `<prefix>-<hash of the checkout path>` to the root `.env` as `CARGO_TARGET_CACHE_PREFIX`, for plain Docker Compose builds. Letters, digits, `_` and `-`. Does not change the Dockerfile. |
| `apt_packages` | `[]` | Builder packages, installed with `--no-install-recommends`. |
| `build_inputs` | `[]` | `{ source, destination }` copies from the build context into the builder. |
| `pre_build` | `[]` | `{ command, outputs }`. `command` is an argv list run before Cargo in the same cache mount. |
| `runtime_files` | `[]` | `{ stage, source, destination }` copies from the builder into a runtime stage. |
| `runtime_binaries` | `[]` | `{ stage, binary }` companion binaries copied to `/app/<binary>`. |
| `runtime_packages` | `[]` | `{ stage, packages }`. The stage uses Debian slim with `ca-certificates` and these packages. |
| `writable_directories` | `[]` | `{ stage, path }` directories owned by `65532:65532`. |
| `downloads` | `[]` | `{ stage, url, archive_sha256, binary, binary_sha256, destination }` tar.gz downloads. |
| `variants` | `[]` | `{ name, features, runtime_packages }` extra builds with Cargo features. |

```toml
[backend.image]
backend_context = "backend"
cargo_build_jobs = 6
build_inputs = [{ source = "fixtures", destination = "/fixtures/" }]

[[backend.image.runtime_packages]]
stage = "worker"
packages = ["git"]

[[backend.image.variants]]
name = "smoke"
features = ["stack-fixtures"]
runtime_packages = [{ stage = "api", packages = ["socat"] }]
```

Validation, from `cli/src/dockerfile.rs`:

- Unknown keys fail. Paths use letters, digits, `/`, `.`, `_` and `-`, with no `..`.
  Build-context sources are relative. Runtime sources outside `/workspace` must be a
  `pre_build` output or below one.
- Every `stage` names a declared binary. `runtime_packages` stages do not repeat, and package names
  start with a letter or digit and hold letters, digits, `.`, `+` or `-`.
- Download URLs are https, and both checksums are 64 hex digits. The Dockerfile uses
  `ADD --checksum`, checks the extracted binary and installs it as root with mode `0555`.
- Variant names match `[a-z][a-z0-9-]*` and do not repeat. Each variant has at least one feature.
  `builder-<name>` builds every binary with those features into its own
  `<app>-cargo-target-<name>` cache, and each binary gets a `<binary>-<name>` stage after the base stages.
- `pre_build` arguments are literals. Use `["sh", "-c", "..."]` for shell syntax. Outputs needed
  at runtime must live outside `target/`, which is a cache mount.

The Rust, distroless and Debian slim bases are digest-pinned by baukit, not by the manifest. The
`RUST_IMAGE`, `RUNTIME_IMAGE` and `PACKAGES_RUNTIME_IMAGE` build args override them. The
Dockerfile always sets `SQLX_OFFLINE=true`, so builds use the committed `.sqlx` metadata. It also
takes `BACKEND_CONTEXT`, `BAUKIT_CONTEXT`, `BAUKIT_DESTINATION`, `LIMITS_FILE`, `GIT_COMMIT` and
`CARGO_TARGET_CACHE_PREFIX`. `scripts/docker.sh` sets that last one to `<app>-<hash>`, where the
hash is the first 12 hex digits of the SHA-256 of the checkout path, so two checkouts never wait for
or rebuild each other's Cargo target cache. A plain `docker build` uses one cache for all checkouts. It
still builds the right program, because the Dockerfile gives every file that changed since the last
build in the cache a new time:

```sh
sh scripts/docker.sh build --target api -f backend/Dockerfile \
  --build-arg BACKEND_CONTEXT=backend .
```

Bind addresses, ports and log settings belong in Helm or Compose. The image has no `EXPOSE`.

## `[web.image]`

`baukit generate dockerfile` also renders `web/Dockerfile` and `web/Dockerfile.dockerignore` for a
Vite web app, and doctor fails when either differs from the render. The image builds `web/` with
the repository root as context and serves `dist/` from nginx as uid 101 on port 8080. A `web/` that
renders the Expo routes gets no web image.

| Key | Default | Meaning |
| --- | --- | --- |
| `extra_inputs` | `[]` | Files or directories outside `web/` that the web build reads, relative to the product root. |

```toml
[web.image]
extra_inputs = ["backend/openapi.json", "generated/"]
```

The build always copies `limits.json` and `tests/fixtures/resource-budget-measurements-v1.json`. In a
product with a backend and sign-in it also copies each `openapi.consumers` file outside `web/`, because the type
check of the account pages' tests reads it.
Each extra input is copied to the same path in the build stage and re-included in the
dockerignore, which still drops `node_modules`, `target` and `.git` below it. Entries use the
backend path rules, with no `..`, no leading `/`, no empty or `.` segments and no repeats. The table
needs `capabilities.web = true`.

`baukit check web-image-inputs` scans the TypeScript and JavaScript files under `web/` that
`pnpm build` reads and fails on any relative import, `export ... from`, dynamic `import()` or
`new URL(..., import.meta.url)` whose target lies outside `web/` and outside the image inputs. It
reads TypeScript and JavaScript only and does not see CSS or files read at run time through
`node:fs`.

## Reference

- `cli/src/manifest.rs`, `cli/src/ports.rs`, `cli/src/dockerfile.rs`, `cli/src/gate_settings.rs`,
  `cli/src/gate_worker_caps.rs`, `cli/src/doctor_layout.rs`
- [`cli/README.md`](../../cli/README.md)
- [The baukit CLI](cli.md)
- [Quality gates](quality-gates.md)
- [Deploy a product](deploying.md)
- [ADR 0010: scaffolding lifecycle](../adr/0010-scaffolding-lifecycle.md)
- [ADR 0011: separate API and ops listeners](../adr/0011-separate-api-and-ops-listeners.md)
