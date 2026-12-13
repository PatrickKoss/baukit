# Quality gate

`sh scripts/quality-gate.sh` runs the strict gate. `make ci` runs the same script and nothing else. `scripts/gate.py` is the runner. It reads the step table from `sh scripts/quality-gate.sh --list-steps`, starts one thread per lane, and calls `sh scripts/quality-gate.sh --step NAME` for each step. `--step` runs one step without the runner, so it neither reads nor stores the result cache. `sh scripts/quality-gate.sh --only NAME[,NAME...]` runs the named steps and the steps they list as `after` through the runner, with its locks, timings and cache, so a rerun of a failed step counts for the next full or affected run on the same inputs. `--only` combines with `--affected`, where it keeps the affected scope and fails when the selection leaves a named step out, and with `--plan` and `--no-cache`; it exits 2 with `--tier`.

## Main must be merged

A full run, with either tier, starts by fetching `main` from `origin` and exits 2 when `HEAD` does not contain it. Two branches that each pass can break `main` together, so run `git merge origin/main` and start the gate again. `--affected`, `--only` and `--step` by hand print a warning instead, and `--plan` does not fetch. The fetch updates only `refs/remotes/origin/main`, stops after 30 seconds and never asks for a password.

The gate warns that main was not checked, and runs, when the fetch fails, when there is no repository, commit or remote `origin`, and in a shallow clone whose history does not reach main. GitHub Actions skips the check, because a pull request run already tests the merge result. A detached `HEAD` and a linked worktree are checked like a branch.

## Lanes

| Lane | Steps in order |
| --- | --- |
| fast | openapi, rust-fmt, migrations, scripts-tests, markdown-links, preflight, baukit-doctor, baukit-check, models, models-inductive, workflow-lint, secret-scan, osv, {% if context.backend %}cargo-deny, contract-breaking, {% endif %}python-lint, shell-lint, metric-names, spec-purposes |
| backend | rust-clippy, rust-msrv, rust-tests, rust-doctests, deploy-config{% if context.backend %}, model-traces{% endif %} |
{% if context.backend %}| mutants | mutants |
| fuzz | fuzz |
{% endif %}| images | images, which builds and starts the backend image when one of its inputs changed |
{% if context.backend %}| kani | kani, only when a file under `backend/crates` has `cfg(kani)` |
{% endif %}| web | web-install, web-build, web-lint, web-unit, {% if not context.backend and context.web %}model-traces, {% endif %}web-service-worker, {% if context.auth_enabled and not context.auth_oidc %}web-bundle, {% endif %}playwright, webkit-repeats |
| mobile | mobile-install, mobile-typecheck, mobile-lint, maestro-lint, native-lint, expo-doctor, mobile-unit, {% if not context.backend and not context.web %}model-traces, {% endif %}mobile-service-worker, {% if context.auth_enabled and not context.auth_oidc %}mobile-bundle, {% endif %}ios-check, android-build, android-boot, android-e2e |
{% if context.web or context.mobile %}| lint-audit | ts-format, ts-unused, ts-duplicates, lint-audit |
{% endif %}| stack | full-stack-e2e, only when `quality.full_stack_e2e = true` |

A product only gets the lanes and steps its capabilities need. Lanes run at the same time. Steps inside a lane run in order and stop at the first failure. Two steps also wait on a step in another lane: `web-build` and `mobile-typecheck` wait for `openapi`, because the OpenAPI step regenerates the client those builds import. The OpenAPI step compiles nothing: `rust-tests` checks the committed OpenAPI document{% if context.mcp %} and `mcp-tools.json`{% endif %} in the same build as the other tests (`openapi_drift`{% if context.mcp %} and `tool_drift`{% endif %}). Run `make openapi` to rewrite the document after a route change.

`android-boot` and `android-e2e` also start only after the compile-heavy steps `rust-clippy`, `rust-tests`, `fuzz` and `kani` have finished, whether they passed or not. Beside Rust compiles and fuzzing the emulator starved: on a 24-core host the guest load reached 72, Chrome Custom Tabs took about 2.6 s per key event, and Android turned typed text into key repeats such as `tteest`. `rust-msrv` runs before `rust-tests` in the same lane, so it ends first too. `rust-doctests` and the `images` lane may run beside the emulators. The wait adds the gap between `android-build` and the end of those steps to the mobile lane. `android-boot` boots the emulators and leaves them running, and `android-e2e` starts the QA services, installs the app on those emulators, runs Maestro and stops everything. When `android-boot` ran, passed or failed, and `android-e2e` did not run to the end (it passed from the result cache, was blocked or not planned, or the gate got SIGINT or SIGTERM), `scripts/gate.py` runs the unlisted `android-stop` step once after the lanes end, which runs `android-env.sh stop` on the emulators this product started. It never runs after an `android-e2e` that ran, because that step stops its own emulators. On SIGINT or SIGTERM the gate starts no further step, sends SIGTERM to the process tree of every running step and SIGKILL 30 seconds later, waits for the lanes, runs `android-stop` when needed and exits 130. `BAUKIT_GATE_INTERRUPT_GRACE_SECONDS` changes the 30 seconds; steps that run `docker compose down` or testcontainers cleanup need about that long. A process that a step detaches on purpose, through `setsid`, a double fork or a detached compose run, leaves the step's tree and the gate does not chase it; containers a step starts are that step's own cleanup job. Steps stay in the gate's process group, so `kill -KILL -- -<pgid>` still ends every step. SIGKILL to the gate pid alone leaves its steps running, so kill the group. A gate killed with SIGKILL runs no cleanup, so its emulators keep running until the next `android-boot` or `bash mobile/scripts/qa/android-env.sh stop`. Run alone, `sh scripts/quality-gate.sh --step android-e2e` exits 1 within seconds when no emulator is booted and names `--step android-boot`. `--step` exits 2 when no `step_<name>` function exists in `scripts/quality-gate.sh` or `scripts/quality-gate.local.sh`, so local steps left out of `list_steps` still run on demand. `[quality.waits_for]` in `baukit.toml` maps a step to the lanes or steps it starts after. An entry replaces the default for that step, so `android-e2e = []` turns the wait off. The example below makes Playwright wait as well. A step never waits for its own lane, and it waits only for planned steps, so an affected run that selects the mobile lane waits for `rust-clippy`, the one backend step that runs as a fast check. The emulator core reserve starts once the waits are over. The gate exits with status 2 when an entry names an unknown lane or step, names a step of the `fast` lane, or waits for a step that runs after the waiting step. `sh scripts/quality-gate.sh --plan` prints each wait.

```toml
[quality.waits_for]
playwright = ["backend", "fuzz", "images"]
```

Each lane writes `.quality-gate/<lane>.log`. Every step appends `name seconds` to `.quality-gate/timings.txt`, which also gets `lane:<lane> seconds` and `total seconds` lines, plus one `fuzz:<target> seconds` line per fuzz target. The gate prints the step table slowest first at the end. When a lane fails, the gate prints the last 40 lines of its log, lists every failed lane, and exits 1. Each line a step writes to its lane log starts with the seconds since the step started, such as `[+12.3s] `; the console output has no prefix. The gate also writes `.quality-gate/timings.json`. Per step it holds the lane, the status and exit code, whether the pass came from the result cache, the granted cores, start and end wall time, the queue time before the step ran, the admission wait and the wait for each lock and slot. Per run it holds the mode, the base, the selected steps, the wall time, the seconds per lane and the worst host sample. A wrapper that waits before it starts the gate, for a slot or a lock, sets `BAUKIT_GATE_REQUESTED_AT` to the epoch seconds it started waiting, and the run gets `pre_gate_wait_s`. Each step gets `BAUKIT_GATE_TEST_REPORT_DIR`, an empty directory `.quality-gate/tests/<step>/` for JUnit or other per-test reports. Set `BAUKIT_GATE_LOG_DIR` to write the logs elsewhere. `sh scripts/quality-gate.sh --plan` prints the chosen steps and stops.

While it runs, the gate samples the host every 15 s and appends one line per sample to `.quality-gate/host.log`: the 1-minute load against the usable cores, the runnable count from `/proc/loadavg`, `MemAvailable`, PSI `some avg10` for cpu, memory and io where `/proc/pressure` exists, and the five processes that used the most CPU since the previous sample. When a step outside the light lanes fails, its `failed with exit` line ends with the worst sample taken while it ran, the one with the highest load per core. A step shorter than the interval gets a sample when it fails. `BAUKIT_GATE_HOST_SAMPLE_SECONDS` changes the interval.

`baukit-check` runs `baukit check agent-docs file-size suppressions lints patterns operability observability template-files fuzz-lockfile security security-txt policy trace-build proofs data-inventory maintenance compliance runbooks test-programs` from the same Baukit checkout as `baukit-doctor`, with the limits in `baukit-check.toml`. With `docs_policy = "enforce"` under `[quality]` in `baukit.toml` it adds the `docs` rule, which keeps plans, trackers and stale versions out of `docs/`. `lints` compares `[workspace.lints]` in `backend/Cargo.toml` with the Baukit baseline, `patterns` runs the Baukit ast-grep rules, `observability` checks that dashboards and rules under `deploy/observability` name only metrics the backend emits or the Baukit catalog defines, `template-files` compares Baukit-owned files with `.baukit/template-files.toml`, and `fuzz-lockfile` fails while git tracks `backend/fuzz/Cargo.lock`. `test-programs` prints a note, and does not fail, for a crate that links more than ten integration test programs. `security` fails on `axum::serve` without connect info, a `.merge(x)` in the bin crate that skips `rate_limited(`, `protect_routes(` or `baukit_ratelimit::layers(`, an `opsService.type` other than `ClusterIP`, and CORS origins that are `null` or plain http outside local config. `security-txt` fails when a `security.txt` lacks `Contact` or `Expires`, when `Expires` has passed, is within 30 days or is more than a year ahead, and when a product with a backend, web app or PWA has no `security.txt`; `--update` renews `Expires`. The other fast steps call `sh scripts/repo-lint.sh`, which runs actionlint and zizmor on `.github/workflows`, gitleaks, osv-scanner on every `Cargo.lock` outside `fixtures/` and `vendor/` directories and on the `web/` and `mobile/` pnpm lockfiles, {% if context.backend %}`cargo deny` on `backend/` and on every other directory that holds a `Cargo.toml` next to a `Cargo.lock`, with that directory's `deny.toml` or else `backend/deny.toml`, {% endif %}ruff on Python files and shellcheck on shell scripts. `mise install` installs the versions pinned in `mise.toml`.

`compliance` reads `compliance/controls.toml`, the product's controls on top of the Baukit catalog. It fails when a product control uses the `BK-` prefix, redefines a Baukit framework, or names an `enforced_by` gate step, test or file that does not exist. The file starts empty, so every Baukit control is inherited.

`models` runs `baukit models check`. It does nothing while `models/` holds only its README. Once a directory under `models/` holds a TLA+ model, the step installs the TLC jar Baukit pins in `deploy/tools.toml`, verified by sha256, into `~/.cache/baukit/tools` (or `BAUKIT_TOOLS_DIR`) and model-checks every config by the naming rules in `models/README.md`. It then needs Java 11 or later on `PATH`.

`model-traces` runs `baukit models verify`, which checks that the code follows the models. It fails when an event of a trace spec has no emission point in the code, runs the paired tests that `models/verify.toml` declares, and checks the traces they write and the golden traces with TLC. A paired test that writes no trace line fails the step. Without a trace spec under `models/` the step does nothing and costs no build. A full run starts it, and so does a change that selects {% if context.backend %}the `backend` lane{% elif context.web %}the `web` lane{% else %}the `mobile` lane{% endif %} or the token `models`. When a paired test covers code that another lane builds, add `model-traces` to the globs of that code under `[quality.affected]`.{% if context.backend %} The step starts one PostgreSQL server for the tests, as `rust-tests` does. The nightly workflow also runs `--step model-mutants`, which plants the bug each paired test declares and fails when the traces still pass.{% endif %}

`models-inductive` runs `sh scripts/models-inductive.sh`. It does nothing until a model under `models/` declares `IndInv ==`. Then it installs the Apalache jar Baukit pins, verified by sha256, into `.tools/bin` and checks that `IndInv` holds initially, is kept by every step and implies `Safety`, and that it is satisfiable. It needs Java 17 or later.
{% if context.backend %}
`mutants` runs cargo-mutants on the Rust lines changed since the merge base with `origin/main`. It first estimates the run from the per-mutant time of the last nightly full run, kept in `.mutants/timing.json`. An estimate above `later` of `[quality.mutants_budget_seconds]` in `baukit.toml` runs nothing and prints `deferred to nightly`; `make mutants-diff` then runs the same check by hand without the budget.

Without the timing of a full run, the step tests mutants until its budget is used up, build included: `first_run` (300 seconds) until it has tested a mutant, then `later` (60 seconds). It tests changed lines in `kernels/` and files with a Kani proof first, then the other changed lines, then the rest of the workspace. It stores the timing it measured, prints how many mutants are left, and keeps the tested ones in `.mutants/progress.json`, so the next run continues with the others. A run that ends before the first mutant prints `0 mutants tested` as its last line and passes, and the result cache does not store that pass. The second such run in a row fails; raise `first_run` then. A hosted runner starts without that file, so it uses `first_run` on every run until the first nightly run on main.

The step runs every test of the workspace against each mutant, the ignored ones included, so it needs Docker. The first test run starts one PostgreSQL server through `sh scripts/quality-gate.sh --test-postgres`, the start counts against the budget, and the server goes when the step ends, is interrupted or is killed. A run that tests no mutant starts none.

A surviving mutant fails the step when its file lies under a `kernels/` directory or holds a Kani proof, and is listed otherwise. A timeout is listed as a timeout and does not fail the step. The nightly workflow runs `make mutants` in shards and refreshes the timing. CI installs cargo-mutants 27.1.0; on a workstation run `cargo install --locked cargo-mutants@27.1.0`. `backend/.cargo/mutants.toml` holds the settings, and `baukit check mutants` requires a `# reason` comment on each exclude.

`images` looks at the changes since the base: `backend/Dockerfile`, `backend/Cargo.lock`, and every file that `include_str!` or `include_bytes!` reads in the backend sources. The debug build of the workspace hides a mistake in those three, because the image build sees only what the Dockerfile copies. Without such a change the step ends at once. Otherwise `scripts/backend-image-smoke.sh` builds every image of the Dockerfile that starts a process, applies the migrations with the `migrate` image to a fresh database, and runs the `api` image read-only and without capabilities until `/readyz` answers 200. The containers share the network of the gate's PostgreSQL container, so the step creates no Docker network and needs no lock. It removes its containers and its database, also after a failure, and keeps the images and the build cache. A full gate on the base commit itself has no change to look at and always builds. Write values the product needs to start, one `NAME=VALUE` per line, to `backend/image-smoke.env`. The file is committed, so it holds no real secret.

`contract-breaking` runs `make contract-breaking`, which compares the OpenAPI document with the newest `v*` release tag through oasdiff. While the product is 0.x and `[release] live` is unset, it lists breaking changes and passes. After that each one fails unless `[openapi] breaking_waivers` in `baukit.toml` accepts it with a reason and a date.

`deploy-values` builds every overlay under `deploy/gitops` with kustomize, then lints and renders the baukit-app chart from the same Baukit checkout with the values of each HelmRelease. It fails when helm rejects the values or when a container sets one env name twice, which server-side apply refuses. That happens when an overlay adds a variable the chart already sets, such as a Redis URL in `worker.env`. It also fails when a release sets `backing.redis.mode: shared` but no Secret in `config.existingSecretRefs` that the overlay renders has a `*__RATE_LIMIT__REDIS_URL` key. Kustomize applies components before the overlay's own patches, so an environment patch that lists `existingSecretRefs` in full drops the ref `backing/redis-shared` appends, and the API starts without its rate-limit store. The step installs the helm and kustomize versions Baukit pins into `~/.cache/baukit/tools`, or `BAUKIT_TOOLS_DIR` when set. It runs in the full gate and when a change matches a `quality.affected` glob that names it; new products map `deploy/**` to it, and `baukit doctor` fails when a glob matches `deploy/gitops` without selecting `deploy-values` or the `fast` lane.{% if context.gitops.external_release %} Another repository releases this product, so the step passes without overlays and skips an overlay that renders no baukit-app HelmRelease.{% endif %}

`deploy-config` renders the same overlays and starts the binary of each container that gets `{{ context.app_env }}_ENVIRONMENT` with `--check-config`, the variables of that container and placeholder secrets. The binary loads its configuration and exits without a connection. The step fails on a key that nothing reads, a missing setting and an invalid value, and prints names of secrets but no secret value. `REPLACE_ME` counts as filled in. When a secret needs a special format, name a placeholder for it under `[placeholders]` in `deploy/config-check.toml`. Declare a variable that only other code reads with `read_elsewhere` in `config_loader`.

`baukit-check` also runs the `policy` rule, which is `baukit policy check`. It renders the baukit-app chart with `deploy/values.yaml` and with each overlay's HelmRelease values, adds the plain objects of the overlay, then runs the Baukit cluster policies and the bundle checks with `kyverno apply`. The bundle checks fail a workload with more than one replica (or an HPA with `maxReplicas` above 1) that no PodDisruptionBudget selects, a workload no NetworkPolicy with a rule selects, and a Service or HPA that selects nothing in the render. One replica needs no PodDisruptionBudget. When `deploy/values.yaml` or `deploy/gitops` exists, the step first installs the helm, kustomize and kyverno versions Baukit pins into `~/.cache/baukit/tools`, or `BAUKIT_TOOLS_DIR` when set. Without both the rule prints a note and passes. It also prints a note for what it does not see, such as the objects of another chart. A namespace of an overlay that is no tenant goes under `[policy] non-tenant-namespaces` in `baukit-check.toml`.

`trace-build` fails a `Dockerfile*` or a `.github/workflows/*.yml` that sets `BAUKIT_TRACE_VALIDATION` to `1` or `true`. That build arg compiles the trace-validation feature, which refuses to start in staging and production, so only `compose.yaml` may set it.

`fuzz` builds every cargo-fuzz target in `backend/fuzz` with nightly Rust and runs each one for 30 seconds. `backend/fuzz/budgets.txt` gives a target its own budget with a `<target> <seconds>` line; `#` starts a comment. Give a target less once its coverage stops growing early, as a small fixed-format decoder does. `BAUKIT_FUZZ_SECONDS` sets every target and overrides the file. The step exits 2 when a line names a target that `cargo fuzz list` does not print or a seconds value that is not a positive integer. It runs in the full gate, not in the fast lane. The step copies `backend/Cargo.lock` to the uncommitted `backend/fuzz/Cargo.lock` first, so the targets build against the versions the backend ships. `backend/fuzz/.gitignore` ignores that copy, and `baukit check fuzz-lockfile` fails when git tracks it; `git rm --cached backend/fuzz/Cargo.lock` fixes that. Crashing inputs land in `backend/fuzz/artifacts/<target>/`. Add a target per parser that takes untrusted bytes, next to `item_body`.

`kani` proves the harnesses in `#[cfg(kani)]` modules under `backend/crates`. Without one the step is not in the table and installs nothing. The first run installs the Kani version pinned in `scripts/quality-gate.sh` into `.tools/`. Each harness gets 60 seconds, or `BAUKIT_KANI_HARNESS_SECONDS`. `--affected` verifies only the crates that changed. The `proofs` rule of `baukit-check` fails a harness whose header is missing or stale or that calls a copy of the code it guards, and it caps a product at 8 Kani harnesses, 2 Verus twins, 6 fuzz targets and 2 TLA+ models. The `baukit-critical-proofs` skill explains the header.

`.github/workflows/nightly.yml` runs `kani` with 30 minutes per harness, `fuzz` with 10 minutes per target, and `--step proof-mutants`, which applies every `Mutant:` line and fails when the proof still passes.
{% endif %}

{% if context.mobile %}`maestro-lint` runs `bash mobile/scripts/qa/maestro-lint.sh` before the emulators boot. It checks every flow below `mobile/.maestro*` with `maestro check-syntax`, which takes about 2 seconds a flow, and runs `BAUKIT_GATE_WORKERS` of them at once. It rejects taps by coordinate (`point`) or `index`, `optional` and `waitForAnimationToEnd`. Wait for an element instead, and tap by `id` or text.

`native-lint` runs ktlint and detekt with their default rules over the Kotlin files Git does not ignore, without `mobile/android/`, which `expo prebuild` generates. It installs both tools with the versions and digests from Baukit's `deploy/tools.toml` and needs Java. A product without its own Kotlin skips the tools. `~/.cache/baukit/tools/bin/ktlint --format` fixes most ktlint findings.

After the flows, `run-maestro.sh` reads the logcat of each Android device that ran one. The run fails when a process of the app logged `FATAL EXCEPTION` or an error from `ReactNativeJS`, and when the log is empty or shows no process of the app. The log stays in `mobile/maestro-debug/`.

{% endif %}## Product extensions

Baukit owns `scripts/`, `web/scripts/`, `mobile/scripts/`, `.github/workflows/`, this document and a few other files. `.baukit/template-files.toml` lists each one with the SHA-256 of its rendered content, and `baukit check template-files` fails when one of them changes. Don't edit them. Put product steps in `scripts/quality-gate.local.sh` instead. The gate sources that file when it exists. A `local_steps` function prints extra rows for the step table, in the format of `sh scripts/quality-gate.sh --list-steps`, and a `step_<name>` function runs each one, with dashes in the name turned into underscores:

```sh
local_steps() {
  echo "dashboard-coverage fast - always -"
}

step_dashboard_coverage() {
  python3 tools/check-dashboards.py
}
```

A product step that runs Node code from `web/` or `mobile/`, such as `node --test` inside an overridden `step_scripts_tests`, starts with `require_node_modules web web-install` (or `mobile mobile-install`). `--step` runs one step without its dependencies, and fast-lane steps cannot wait for the install steps, so on a fresh checkout the step otherwise fails with only `Cannot find module`. The helper exits 1 and names the install step to run first.

{% if context.web or context.mobile %}The `ts-format` step runs `baukit-format` from `@baukit/eslint-config`. It fails when a tracked file of an app, or a TypeScript or JavaScript file elsewhere, differs from the prettier format of `@baukit/eslint-config/prettier`. It skips the directories the lint ignores (`dist/`, `coverage/`, `generated/`, `.expo/`, `.turbo/`), files with `@generated` in the first lines, `pnpm-lock.yaml` and `privacy-manifest.json`. `corepack pnpm --dir {{ "web" if context.web else "mobile" }} exec baukit-format --write` formats the rest.

The `ts-unused` step runs `knip --production` in each app. It fails on a file, export or type that only tests use, and on an import cycle. When a tool loads a file that no other file imports, add the file to `entry` in the app's `knip.json`.

The `ts-duplicates` step runs jscpd through `scripts/new-clones.py`. It fails when the branch adds a copy of existing code. Clones that the merge base already has pass, also when you edit them. A line that a commit listed in `.git-blame-ignore-revs` reformatted counts for the commit that changed it before, so a `baukit-format --write` commit adds no clones.{% if context.web and context.mobile %} It does not compare `web/` with `mobile/`, because the two apps share no package.{% endif %} It skips every file of `openapi.consumers` in `baukit.toml`. List other generated files under `ignore` in `.jscpd.json`.

The `lint-audit` step runs `baukit-lint-audit` from `@baukit/eslint-config`. It fails when a tracked TypeScript or JavaScript file has no lint config, a rule weaker than the shared one, or a missing compiler flag. Only files with `@generated` in the first lines may be ignored. It loads the ESLint config of every package, so a product with another package, such as a browser extension, names the steps that install it: `lint_audit_after=extension-install`.

{% endif %}The file can also redefine a template step function when a product has to replace it. CI runs the local steps as part of `sh scripts/quality-gate.sh`. A product on the standard profile has no gate, and its generated CI runs each `local_steps` row from the `Generated repository scripts` job instead.

After a Baukit upgrade re-renders the template, review the changes to the owned files and run `baukit check template-files --update` to record the new hashes.

{% if context.mobile %}`mobile/scripts/qa/local.sh` is the product hook file for the QA scripts. `mobile/scripts/qa/local.sh.example` lists the variables a hook can rely on and the hooks themselves; start your file with `# shellcheck shell=bash`. `run-maestro.sh` also reads the hook `qa_maestro_flows index count`, which prints the flow files device `index` of `count` devices runs, so a hook can shard flows without reading `run-maestro.sh` internals. `qa_ios_bundle_id` (or `BAUKIT_QA_IOS_BUNDLE_ID`) sets the iOS bundle id, `qa_apk_variant` (or `BAUKIT_QA_APK_VARIANT`) set to `debug` builds a debug APK with the JS bundle embedded, and `BAUKIT_QA_GRADLE_LOG` tees the Gradle output to a file. When `android-env.sh start` or `boot` fails, it stops the emulators it started. `run-maestro.sh` re-applies `adb reverse` before every flow. `services.sh`, `android-env.sh` and `run-maestro.sh` source it when it exists. It can set `qa_emulator_args` (extra `emulator` arguments, for example `-accel off`), `qa_reverse_ports` (extra `adb reverse` ports), `qa_maestro_args` (extra `maestro test` arguments, for example `--exclude-tags slow`){% if context.backend %}, `qa_compose_services` (the compose services to start, all when empty) and `qa_cargo_bins` (extra binaries built with the API). It can also define the functions `qa_services_env` (after the template exports, to add or override environment), `qa_before_api` (after migrations, for example to seed data), `qa_after_api` (once the API is ready, to start a peer service) and `qa_stop_services` (to stop what the other hooks started){% endif %}.

{% endif %}{% if context.web %}`web/src/design-tokens.json` replaces the example tokens in `web/scripts/generate-tokens.mjs`. The script rejects tokens that miss the WCAG contrast checks. `web/src/tokens.extra.css` is appended to the generated `tokens.css`.

{% endif %}
## Workers

`BAUKIT_GATE_CORES` sets the cores the gate may use. It defaults to `nproc`. All lanes draw from that one budget. When a step starts, the runner divides the budget by the lanes that still have steps to run, not counting light lanes, and caps the result so each worker has `BAUKIT_GATE_WORKER_MEMORY_MB` (default 1024) of the host's total memory. The step takes that many cores out of the budget, or what is left, and returns them when it ends. A step waits while the budget is empty, so the running steps never hold more than `BAUKIT_GATE_CORES` together, and a lane that finishes early leaves bigger shares to the steps that start after it. `.quality-gate/step-seconds.txt` keeps the last 5 passed times of every step across runs, and the median is the step's expected time, so a partial run such as `--affected` leaves the other steps' times in place, while `timings.txt` describes only the latest run. A step with a recorded time takes its fraction of the budget by its time against the steps that have not started (steps without a time count as the average), at most the free cores and never below the even share; steps without history keep the even share. The share goes to `CARGO_BUILD_JOBS`, Jest `--maxWorkers`, `VITEST_MAX_WORKERS`, Playwright `E2E_WORKERS`, Gradle `--max-workers` (`BAUKIT_QA_GRADLE_WORKERS`) and the CMake job pools of native modules (`BAUKIT_QA_NATIVE_JOBS`, applied by `mobile/scripts/qa/native-jobs.init.gradle`). The gate never reads `Committed_AS`.

Steps that wait for cores take them longest expected time first, lane order among steps without a time. A waiting step whose minimum does not fit yet lets a shorter step that fits start in the meantime, but only for 60 s: once the top waiting step has waited that long, no other step starts until it fits, so freed cores collect for it. 60 s is about one short step's run, enough to fill a gap without keeping an emulator or cluster step waiting behind a stream of short ones. Lanes also start in that order. The history is shared by every worktree of the repository in `~/.cache/baukit/gate-results/<repo>/step-seconds.txt`, next to the result cache, and a fresh worktree reads it; `.quality-gate/step-seconds.txt` fills steps the shared file lacks. With `CI` set or `BAUKIT_GATE_CACHE=off` only the local file counts.

`[quality.max_cores]` maps step names to the most worker cores the step gets. The cap applies to the even share, the weighted share and the emulator reserve, and the step's `step_costs` cores come on top. The rest of the budget stays free for other steps. Use it for a long step whose work runs one process at a time, which would otherwise take most of the pool when few lanes are left and keep short steps waiting. The gate rejects an unknown step name, a value below 1 and a cap below the step's `min_cores`. Without the key nothing changes.

`[quality.step_costs.<step>]` charges work a step runs outside its own workers, such as Docker, k3d, emulators, Gradle or TLC. The step starts once its share fits; its `cores` then come out of the budget as debt, which may take the free count below zero, and later steps wait until the step ends. The step's workers stay at the share. With a shared core pool the debt stays with the gate that owes it. `memory_gb` counts as already taken from `MemAvailable` when admission checks the host, for this step and for every costed step that started in the last 5 minutes. After that window the cluster or emulator shows up in `MemAvailable` itself. Without costs a step behaves as before. Light steps take no costs.

`quality.jobserver = true`, or `BAUKIT_GATE_JOBSERVER=on`, creates one GNU make jobserver FIFO sized to the gate's core share and passes it to every step through `MAKEFLAGS` and `CARGO_MAKEFLAGS`, with `CARGO_BUILD_JOBS` set to the same size. Every cargo process then draws its jobs from one pool. It is off by default and still experimental.

`[gate.worker-caps]` in `baukit.toml` caps single variables for tools with a ceiling. The gate exports the smaller of the share and the cap, and at least 1, to every step. `E2E_WORKERS` is capped at 8 without an entry, because each Playwright worker starts a browser with several processes of its own. An entry replaces that cap, up or down:

```toml
[gate.worker-caps]
E2E_WORKERS = 4
```

The keys are `BAUKIT_GATE_WORKERS`, `CARGO_BUILD_JOBS`, `NEXTEST_TEST_THREADS`, `RUST_TEST_THREADS`, `VITEST_MAX_WORKERS`, `E2E_WORKERS`, `BAUKIT_QA_GRADLE_WORKERS` and `BAUKIT_QA_NATIVE_JOBS`. The gate exits with status 2 and `baukit doctor` fails when a key is unknown or a cap is not a positive integer.

{% if context.backend %}nextest does not follow the share. `rust-tests` runs 8 tests at once, because most tests wait for PostgreSQL instead of a core, and a share of 2 cores would double the step's time. `[gate] nextest-threads` sets another number, and each thread still needs `BAUKIT_GATE_WORKER_MEMORY_MB` of the host's memory. Raise it only while the test server has connections left:

```toml
[gate]
nextest-threads = 12
```

{% endif %}`android-boot` and `android-e2e` each wait until they can take at least `BAUKIT_GATE_EMULATOR_CORES` cores, so the emulators keep their share while other lanes still run. It defaults to 2 per emulator, from `quality.android_emulators` or `BAUKIT_QA_ANDROID_EMULATORS`, and never more than the budget.

`quality.light` in `baukit.toml` lists lanes or steps that take no share, for steps that mostly wait or run one process. Its default is `[]`. The `fast` lane is always light. A light step still gets the current share in its environment. The gate and `baukit doctor` reject names that are no lane or step of the gate. Each step prints the cores it started with, the seconds since the gate started, how long it waited for cores, and how many cores stayed free, for example `gate: [android] android-e2e started with 6 cores, at +222 s after waiting 0 s, 0 of 12 cores free`. The lane log records the cores after the step name.

## Sharing the host with other gates

Two environment variables let several gates run on one machine at the same time. Both are unset by default, which keeps the behavior above, and CI leaves them unset.

`BAUKIT_GATE_LOCK_DIR` names a directory with one `<resource>.lock` file per host resource. A step that needs resources queues a ticket in `$BAUKIT_GATE_LOCK_DIR/queue` that names each one and whether it wants it exclusively, shared or as a creator. It then takes all its `flock` files in one non-blocking pass, `android` first, `docker-network` next and any other resource after those by name, and releases them when the step ends. It never holds one lock while it waits for another. It starts the pass only when no earlier live ticket conflicts with it, and two tickets conflict when they name one resource and do not both want it shared or both as creators. A later step therefore cannot overtake an earlier one, which bounds every wait by the holders ahead. A step that needs two locks cannot starve behind single-lock steps that keep arriving, and an exclusive, shared or creator step cannot starve behind a stream of steps from another mode, because `flock` alone grants in no particular order. Shared and creator holders take `<resource>.lock` shared, take `<resource>.shared.lock` or `<resource>.creator.lock` shared for their own mode, and then try the other mode's file exclusively and release it at once. That try fails while any holder of the other mode runs, so the two modes never overlap, and holders of one mode never refuse each other for longer than one poll. Exclusive holders take `<resource>.lock` exclusively. The kernel drops a dead gate's ticket and locks. Waiters poll every 50 ms.

Chromium reports `ERR_NETWORK_CHANGED` when `docker network create` or `docker network rm` runs on the host. Starting and stopping containers does not trigger it. A browser inside a container, such as a Playwright `run-server` container that a host client drives, does not see these changes. The `docker-network` resource covers this. `android-e2e` takes it as a creator because `services.sh` starts the QA backend with `docker compose up`, and compose creates a project network, and the browsers it drives run inside the emulators, not on the host network. `android-boot`, `android-e2e` and `android-debug` take `android`, which covers boot, install and Maestro on every emulator of the host. Steps that run through `scripts/with-loopback-network.sh`, which wraps `playwright` and `webkit-repeats`, take no lock because the namespace isolates them from host network changes. A product step that drives a browser on the host network and does not use that wrapper declares `docker-network` under `[quality.shared_resources]`, so such steps run together and wait for creators and exclusive holders. A step that creates or removes Docker networks, such as compose with its own network or Testcontainers `with_network`, and drives no browser on the host network declares it under `[quality.creator_resources]`, so creators run together and wait for shared and exclusive holders. A step that does both declares it under `[quality.resources]`. A step named in more than one of the three tables for one resource takes it exclusively.


```toml
[quality.resources]
android = ["emulator-smoke"]
docker-network = ["compose-and-host-browser"]

[quality.creator_resources]
docker-network = ["compose-e2e"]

[quality.shared_resources]
docker-network = ["host-browser-e2e"]
```

With a lock directory set, steps that hold a resource start only after the `fast` lane has passed. When it failed they print `not run (fast lane failed)` and never queue for a lock. A `fast` step therefore cannot run after such a step, directly or through other steps. The gate then exits with status 2 before it runs anything and names both steps. A step waits for its locks before it draws cores, so a queued step holds none.

`BAUKIT_HEAVY_SLOT_DIR` names a machine-wide directory of counted resources. A counted resource admits `capacity` holders at once through `<resource>.slot-<n>.lock` files, and a heavy step leases one slot of each counted resource it maps to with a non-blocking `flock`, polling every 500 ms, before it takes its locks and cores. It holds the slot only while it runs, and the kernel frees the slot of a gate that dies. `emulator-browser` covers `android-e2e`, `playwright` and `webkit-repeats`; `docker-heavy` covers `rust-tests` and `full-stack-e2e`. Both have capacity 2, and `BAUKIT_GATE_RESOURCE_CAPACITY="docker-heavy=1 emulator-browser=3"` changes it for every gate on the host. `[quality.resources]` adds steps or lanes to either one, for example `docker-heavy = ["integration"]`. A step `--affected` does not plan takes no slot. The step's environment gets `BAUKIT_HEAVY_SLOT_HELD` with the slots it holds, and the gate does not lease a resource again when `BAUKIT_HEAVY_SLOT_HELD` already names one of its slots, so a wrapper that holds a slot does not deadlock at capacity 1. `python3 scripts/gate_locks.py lease docker-heavy -- COMMAND` runs a command outside the gate under a slot. Without `BAUKIT_HEAVY_SLOT_DIR` there are no leases. `--plan` prints a `leases:` line per step.

### Admission by host pressure

Counted leases and the core pool only count the gate's own work. Before a heavy step leases a counted resource or draws cores, the gate also takes fresh samples of the host from `/proc` until all of these sit inside the limits of `[quality.admission]`: the 1-minute load per usable core, the runnable count from `/proc/loadavg` per core, `MemAvailable` as a percentage of `MemTotal`, and PSI `some avg10` for cpu, memory and io where `/proc/pressure` exists. WSL has no `/proc/pressure`, so PSI is skipped there. Light steps and cached steps skip admission. The lease capacity stays the hard cap: admission only delays a step, it never lets one past a full lease.

A step starts only when every value is inside its limit tightened by `band`: below `limit * (1 - band)` for the maximums and above `limit * (1 + band)` for the memory floor. The admission then writes the wall time into `admission.stamp` under an `flock`, in `BAUKIT_HEAVY_SLOT_DIR`, else `BAUKIT_GATE_LOCK_DIR`, else the gate's log directory. Any other admission within `settle_seconds` of that stamp, in this gate or another one, waits out the rest of the window plus a random jitter of up to `jitter_seconds` and then samples again. Two gates that read the same good sample therefore start one step, not two, and the second sees the load the first one added. A quiet host, with every value inside half of its admission limit, skips the settle window, so the lanes of one gate on an idle machine still start together. While the host is over a limit, the step prints `waits for the host` with the values over their limit once and samples every `poll_seconds` plus jitter. After `max_wait_seconds` it starts anyway, so a starved host slows the gate but never hangs it. It still waits out the settle window of the step that started before it. Steps that reach the maximum wait together therefore start one by one, and each one prints `starts after ... s, past the maximum admission wait, although the host is over its limits`.

The summary lists the queue time of every step that waited, apart from its run time. Queue time runs from the moment a step is ready until its command starts, so it covers admission, leases, locks and cores.

```toml
[quality.admission]
enabled = true
max_load_per_core = 1.5
max_runnable_per_core = 2.0
min_mem_available_percent = 15
max_psi_some_avg10 = 40
band = 0.2
settle_seconds = 30
jitter_seconds = 10
poll_seconds = 5
max_wait_seconds = 600
```

These are the defaults, and every key is optional. `enabled = false` turns admission off, and so does `BAUKIT_GATE_ADMISSION=off` for one run. The gate exits with status 2, and `baukit doctor` fails, on an unknown key, a negative number, a `band` of 1 or more or a `poll_seconds` of 0.

The defaults come from a 24-core WSL host with 46 GiB of RAM and no PSI. Idle, it sat at load 2.1 (0.09 per core), 1 runnable and 52% `MemAvailable`. During `--step cli-tests` the load stayed between 2.4 and 7.3 (at most 0.31 per core), the runnable count peaked at 30 (1.25 per core) and `MemAvailable` stayed near 50%. Passing full gates run at a load near the core count, about 1.0 per core. Starved runs, with doubled Maestro key input, an emulator boot ANR and missed wall-time limits, ran at load 30 to 100, 1.25 to 4 per core, and six parallel product gates drove the load into the thousands and rebooted WSL. With a load limit of 1.5 and a band of 0.2, a step starts below 1.2 per core: above a passing gate's own load, below the point where starved runs began. The runnable count jumps from one sample to the next, so its limit of 2.0 (start below 1.6 per core) sits above the 1.25 peak of a medium step and only holds a step back on a host that is already saturated. The 15% memory floor (start above 18%, 8.4 GiB here) leaves room for an emulator or a Playwright run. The PSI limit of 40, start below 32, is a guess and not a measurement, because this host has no PSI: at `some avg10` 32, tasks wait on the resource a third of the time. The settle window of 30 s covers half of the 1-minute load average's reaction to a new step. The 600 s maximum wait matches `BAUKIT_QA_ANDROID_LOAD_WAIT_SECONDS`. Scale the per-core limits down on a host with slow cores or little RAM per core.

`BAUKIT_GATE_CORE_POOL` names a directory of `slot-<n>.lock` files, one per core up to `BAUKIT_GATE_CORES`. Every step draws its cores by taking slots with a non-blocking `flock`, so gates on one host never run more cores than the pool has. Each gate registers in `$BAUKIT_GATE_CORE_POOL/gates`, and the share of a step is computed from the pool size divided by the number of live gates, so two gates at once start with half the pool each instead of the first one taking all of it. A step that finds too few slots polls every 200 ms. The kernel frees the slots when a step ends or the gate dies. Step lines report `waited N s for android.lock` and `N of M pool cores free`.

The gate opens lock and slot files with close-on-exec and starts steps with `close_fds`, so emulators, backends and previews that outlive a step hold none of them.

Tests that must not run in parallel belong in a nextest test group in `backend/.config/nextest.toml` or in a separate Jest project. Don't add `--runInBand` or a one-thread setting for the whole suite.

nextest starts the test binaries with the highest `priority` in `backend/.config/nextest.toml` first. Give a slow binary a priority there, so it does not start last and finish alone while the other threads sit idle.

## Steps on another host

A heavy step can run on another host over SSH while this one is busy. It is off until `baukit.toml` names the step and a file on your machine lists the hosts:

```toml
[gate.remote.playwright]
memory-gib = 10
shards = 2
prepare = ["web-install", "web-build"]
environment = ["E2E_WEB_PORT"]
```

`memory-gib` is the memory limit of the step on the other host. `shards` splits the step over up to that many hosts, and the step fails unless the tests of all shards add up to the full list. Of the template's steps only `playwright` can be split. `prepare` lists the steps that run there first; without it all steps run that this one starts after. `environment` names the variables that go along. The gate refuses names that look like secrets or point at Docker, so a step that needs a secret always runs here. When another `BAUKIT_*` variable is set that the host would not get, the step stays here and the gate names the variable. Android builds and emulators, the `images` step and the steps whose files later steps read can't leave.

The hosts are in `~/.config/baukit/gate-hosts.toml`, or in the file `BAUKIT_GATE_HOSTS` names. The gate refuses a file inside the repository.

```toml
[[host]]
name = "builder"
ssh = "builder"
path = ["~/.local/share/mise/shims", "~/.cargo/bin"]
environment = { DOCKER_HOST = "unix:///run/user/1000/docker.sock" }
```

`ssh` is the destination, with user, port and key in your SSH config. `path` goes in front of the host's `PATH`, because a shell without a terminal often lacks the tool directories. `lock` names a lock file that other programs on that host take too, and `directory` moves the kept checkouts out of `~/.cache/baukit/gate-remote`. The host needs systemd with a user session, Python 3.11.4, git and the tools of the step, for Playwright also the browsers and their system packages. Connect once by hand first: the gate accepts only host keys it knows and never asks for a password.

At the start the gate pushes the commit to each host, into a ref below `refs/baukit-gate/`, and asks for its tool versions. It names a host that does not answer and goes on without it. A step then leaves only when the admission sample says this host is over its limits. It draws no cores, locks or memory here, and the Android steps do not wait for it. When no host is free, the step runs here like any other.

On the host the step runs in a systemd scope in `agents.slice` with the memory limit, and its output appears in the lane log. Containers the step starts run outside that scope and its limit. When you stop the gate, when it crashes or when the connection breaks, the host stops the scope and removes the containers the step left. A broken connection and a step killed for its memory fail the step. They never skip it. Reports and screenshots of a failed step stay on the host in `<directory>/<repository>/checkout` until the next run there.

A pass on another host counts in the result cache with the tool versions of that host, and a hit reads `cached (passed at <sha> on builder, <age>)`. Hosts with different versions that share a step leave no pass. The gate runs everything here when the tree has uncommitted files, when baukit is a path dependency, and with `BAUKIT_GATE_REMOTE=off`.

## Single runs

Each suite runs once. nextest runs every Rust test, including ignored ones, under `cargo llvm-cov`, and the coverage floor comes from that run. `rust-doctests` runs `cargo test --doc` because nextest can't run doctests. `rust-tests` starts one PostgreSQL container, exports its URL as `BAUKIT_TEST_POSTGRES_SERVER_URL`, and removes it when the step ends; each `baukit-test` PostgreSQL fixture creates its own database there instead of starting a container. A fixture that stops, pauses or networks its server, or creates roles, calls `with_own_container()`. Jest and Vitest coverage come from the only unit test run. `android-build` builds the debug and release APKs from one prebuild, and `android-e2e` installs that release APK for Maestro.

## Caches

{% if context.web %}After the specs, the `playwright` step compares the screens of `web/e2e/qa.config.ts` with the baselines in `web/e2e/screenshots`. That run needs Docker. An affected run compares them when web code or the e2e files changed.

The `playwright` and `webkit-repeats` steps run inside a network namespace without a way out through `scripts/with-loopback-network.sh`, unless `quality.webkit_config` names another suite for `webkit-repeats`. Chromium aborts module requests with `net::ERR_NETWORK_CHANGED` when another process on the host creates or removes a Docker network, and the namespace hides those changes. `navigator.onLine` is `true` inside, localhost works, and a request to an outside address or name fails at once. The helper needs unprivileged user namespaces and the veth interface type that Docker also uses, and exits 69 when either is unavailable. On Ubuntu 24.04 and later, `sudo sysctl -w kernel.apparmor_restrict_unprivileged_userns=0` enables them; `ci.yml` does this before the gate. On a host that cannot enable them, `BAUKIT_E2E_NETWORK_ISOLATION=0` runs the suites on the host network and the flake returns. Only suites that talk to the preview server and stubbed APIs belong behind the helper. Suites that start Docker containers or reach the outside network must not use it.

{% endif %}The gate prints its cache settings before it starts. It uses the compiler cache that `RUSTC_WRAPPER` names and prints the wrapper and its cache directory, for example `rustc wrapper sccache, cache dir ~/.cache/sccache`. `[gate] compiler-cache = true` in `baukit.toml` uses kache when it is installed and sets `CARGO_INCREMENTAL=0`, because kache skips crates that compile incrementally. It is off by default. A `RUSTC_WRAPPER` in the environment wins over the setting, also an empty one, and `sh scripts/quality-gate.sh --no-compiler-cache` runs without any wrapper. Run the gate once a night with that flag, so a wrong hit of the compiler cache cannot stay hidden. kache leaves read-only files in `backend/target`, so run `rm -rf backend/target` once when you turn it on or off. `--step` by hand takes `RUSTC_WRAPPER` from your shell and ignores the setting. Without the setting an unset `RUSTC_WRAPPER` means no wrapper, also when `sccache` is on `PATH` or `~/.cargo/config.toml` names one, so two wrappers never share a target directory. `CARGO_HOME` defaults to `~/.cargo`, `GRADLE_USER_HOME` to `~/.gradle` and `PLAYWRIGHT_BROWSERS_PATH` to `~/.cache/ms-playwright`, so worktrees share downloads. Gradle's build cache is the exception: `mobile/scripts/qa/build-cache.init.gradle` keeps it in `mobile/.qa/gradle-build-cache`, because a cached manifest merge holds the absolute paths of the checkout that stored it. Cargo, Gradle, pnpm and Playwright lock their caches, so two worktrees can gate at once. `backend/Dockerfile` mounts the cargo registry and git directories with `sharing=locked`, and keeps the target directory per checkout through `CARGO_TARGET_CACHE_PREFIX`.

## Android emulator

`quality.android_emulator_port` in `baukit.toml` sets the emulator console port. `BAUKIT_QA_ANDROID_PORT` overrides it for one run. `quality.android_emulators`, 2 by default, sets how many emulators the gate boots. Each emulator takes its console port and the ADB port after it, and the next emulator starts two ports higher, so two emulators at 5644 take 5644 to 5647. `BAUKIT_QA_ANDROID_EMULATORS` overrides the count for one run. The second and later emulators boot only when the host is quiet, with every value inside half of its `[quality.admission]` default; otherwise the run boots one emulator and prints the values that were too high. {% if context.mobile %}On one device `run-maestro.sh` runs the flows one at a time. Maestro 2.8.0 ignores `--include-tags` and `--exclude-tags` for a single flow file, so `mobile/scripts/qa/maestro-tags.py` applies the ones in `qa_maestro_args`, and those of a `--config` file, to the flow list first, and the run fails with exit 1 when no flow is left. Every flow runs even after one fails, and the run exits with the first failing status. A flow that stalls stops the run, as in the sharded run. The flows a `qa_maestro_flows` hook gives each device go through the same filter. A device left without a flow runs nothing, and the run fails only when no device has one. {% endif %}Declared `qa_maestro_shards` keep one emulator per shard.

Before `android-env.sh start` or `boot` launches local emulators, it compares the host's 1-minute load average per core with `BAUKIT_QA_ANDROID_MAX_LOAD_PER_CORE` (default 2.0). Above it, the script checks again every 15 seconds for up to `BAUKIT_QA_ANDROID_LOAD_WAIT_SECONDS` (600) and then exits 1 with the load it saw. Emulators started on a host that loaded spend over 5 seconds on one input event, and Android raises an input dispatch ANR. The check runs after the gate has taken its `BAUKIT_GATE_EMULATOR_CORES` reserve, which only splits the gate's own core budget and does not see other gates on the host. Leased emulators skip it.

With `BAUKIT_QA_DEVICE_BROKER` set to a pruefstand URL, `android-env.sh start` and `boot` lease the emulators from that broker instead of booting AVDs. They run `pruefstand lease --api 36 --count <emulators> --ttl 30m --wait 10m`, append `BAUKIT_QA_DEVICE_BROKER_ARGS`, `adb connect` each leased serial and hand the serials to Maestro through `android-serial`. `PRUEFSTAND_TOKEN` must be set. `BAUKIT_QA_ANDROID_API_LEVEL`, `BAUKIT_QA_DEVICE_LEASE_TTL` and `BAUKIT_QA_DEVICE_LEASE_WAIT` change the lease flags. A background loop sends `pruefstand heartbeat` every `BAUKIT_QA_DEVICE_HEARTBEAT_SECONDS` (60) while `BAUKIT_QA_DEVICE_OWNER_PID` lives, or the calling shell when that is unset. The gate sets it to its own PID. `android-env.sh stop` releases the leases, and a failed `start` releases them on exit. When the broker has no free devices within the wait, `start` exits 3. The gate then holds no `BAUKIT_GATE_EMULATOR_CORES` reserve, since the emulators run elsewhere.

A host that cannot reach the cluster network, like the lab desktop, sets `BAUKIT_QA_DEVICE_PORT_FORWARD` to a kube context next to `BAUKIT_QA_DEVICE_BROKER`. `start` then runs `pruefstand lease ... --port-forward <context>` in the background, writes its output to `android-forward.out` and its PID to `android-forward.pid` in the state directory, and waits for one `127.0.0.1:<port>` serial per emulator. The wait lasts `BAUKIT_QA_DEVICE_LEASE_WAIT` plus `BAUKIT_QA_DEVICE_PORT_FORWARD_START_SECONDS` (120). The CLI heartbeats its own leases, so no heartbeat loop runs. A watchdog sends the CLI SIGTERM when `BAUKIT_QA_DEVICE_OWNER_PID` exits, or the calling shell when that is unset. `scripts/gate.py` sets it to its own PID unless the caller set it, so leases from `android-boot` last until `android-e2e` or the gate's `android-stop` teardown releases them, and end when the gate exits. `stop` disconnects adb and sends SIGTERM, and the CLI releases the leases and stops the forwards; `stop` waits up to 60 seconds for it. A CLI that already exited is reported and does not fail `stop`, since its leases were released or expire after their TTL.

Ports from 5556 to 5811 form blocks of 8, starting at 5556, 5564, 5572 and so on. A block holds up to 4 emulators. Each product owns one block, and its range must stay inside the block that holds its first port. `baukit doctor` prints the range and the block, and rejects an odd port, a port outside 5556 to 5810, or a range that runs past its block. `baukit new` picks one of the 16 blocks from 5556 to 5683 from the product name. The blocks from 5684 up stay free for Baukit's own lanes and one-off runs: Baukit's `native-android` lane uses 5780 to 5783, from `scripts/ci-gate.toml`. Two products in one block share emulators, so give each product its own block.

Some example ranges:

| Product | Port | Emulators | Range | Block | Overlaps or past its block |
| --- | --- | --- | --- | --- | --- |
| `alpha` | 5564 | 3 | 5564 to 5569 | 5564 to 5571 | |
| `beta` | 5592 | 2 | 5592 to 5595 | 5588 to 5595 | `gamma` |
| `gamma` | 5594 | 2 | 5594 to 5597 | 5588 to 5595 | `beta`, past its block |
| `delta` | 5674 | 2 | 5674 to 5677 | 5668 to 5675 | past its block |

`beta` keeps its range. `gamma` moves to a free block. A product that moves picks a free block, sets the block's first port, and keeps the block for itself only.

The first boot is a cold boot. Once systemui is idle and the health check passes, `android-env.sh` runs `cmd package bg-dexopt-job` and then reads the guest's `/proc/stat` every 10 seconds until the emulator uses less than one core over a window. `BAUKIT_QA_SETTLE_TIMEOUT_SECONDS`, 600 by default, bounds the dexopt run and the wait together. Past it, the script prints `did not settle` and saves anyway. A device that drops off ADB while it settles fails the start. The script then repeats the health check, clears logcat and saves the snapshot, so later boots don't resume the first boot's dexopt and Play services work.

The snapshot is named `baukit-clean-<hash>`. The hash covers the system image path and its `source.properties`, the `hw.*` settings in the AVD's `config.ini`, the GPU mode, the emulator features and `snapshot_schema` in `android-env.sh`, so a change to any of them makes a new snapshot instead of loading a stale one. The Baukit version is not part of it, so a re-pin reuses the snapshot. After saving a new snapshot, the script deletes the AVD's other `baukit-clean*` snapshots, about a gigabyte each. It keeps only the current snapshot and any snapshot that a running emulator of the same AVD loaded, read from that process's `-snapshot` argument. It marks a finished save with `<avd>.avd/<snapshot>.ready` and loads only a marked snapshot. The cold boot and save hold a lock on `<avd>.avd/baukit-snapshot.lock`, so a second gate of the same product waits for the first save and then loads it. Delete the `.ready` file to force a cold boot. The emulators render with `-gpu swiftshader_indirect`, or the mode in `BAUKIT_QA_ANDROID_GPU` (`gpu_mode` in `android-env.sh`). They start with `-feature -Vulkan` (`emulator_features`), which turns guest Vulkan off, so Chrome and WebView fall back to GL on the software renderer instead of a Vulkan path that misbehaves there. A Maestro run on Android records each device's logcat and Chrome `versionName` while it runs. When a run fails, it keeps them as `logcat-<device>.txt` and `chrome-version-<device>.txt` in the debug directory, so a WebView failure can be tied to the Chrome build on that emulator. Passing runs discard both. Products whose flows toggle Wi-Fi set `quality.android_wifi = true`, or `BAUKIT_QA_ANDROID_WIFI=1` for one run. Netsim otherwise shares one Wi-Fi access point across every emulator on the host, so with the setting on the emulators start with `-feature -WiFiPacketStream`. It is off by default, because some apps, a VPN service among them, lost the adb connection of a second emulator under the flag. With the setting on, after each boot the script turns airplane mode off, enables Wi-Fi and waits until `ip -4 route get 10.0.2.2` leaves through `wlan0`. `BAUKIT_QA_WIFI_TIMEOUT_SECONDS`, 90 by default, bounds that wait. The script prints how long each emulator took. Past the limit, the start fails with `has no Wi-Fi route to 10.0.2.2` and prints the last route and the first lines of `cmd wifi status`. After `sys.boot_completed`, the script waits until systemui has a stable PID and a focused window that is no "Not Responding" dialog. The health check reads `am_anr` and `am_crash` lines from logcat and `dumpsys activity lastanr`, and fails on either. Each emulator boots its own writable AVD: index 0 uses `<avd>`, index N uses `<avd>-N`, created from `<avd>`'s `config.ini` and recreated when that file changes. No emulator runs with `-read-only`. The first emulator boots alone and saves the snapshot if it's missing. With more than one emulator, the script then stops it and copies its disks and snapshot into each extra AVD that has none (`qa: seeded <avd>`), rewriting the snapshot's `hardware.ini` for the clone, so the extra emulators quick-boot instead of cold-booting one after another. The others then quick-boot from their own copy of that snapshot, and each gets the same idle and health checks and the release APK. With two or more emulators, `run-maestro.sh` passes every flow once to `maestro test --shard-split <n>` with all serials in `--device`, and it checks every device while Maestro runs. When adb has not listed one as a device for `BAUKIT_QA_DETACH_GRACE_SECONDS`, 30 by default, it stops Maestro with `emulator <serial> died during the sharded run`. The grace covers a single slow `adb get-state` under load, which once stopped a run while the emulator kept working. With one emulator, or one flow, the flows run in order and the script checks the device before each one, stopping with `emulator <serial> died before <flow>`. Flows don't rerun. Right before each Maestro start, `mobile/scripts/qa/android-adb.py --await-devices` reads `adb devices` every `BAUKIT_QA_POLL_SECONDS` until every serial it lists is in state `device`. Maestro 2.8.0 opens a transport to each serial the adb server lists, and one that is booting, offline or unauthorized makes it report every Android device as not connected. On a shared host that serial is often another session's emulator, since every session uses the adb server on port 5037. Runs on one emulator therefore pass `--host localhost --port <adb port>` in place of `--device`. Maestro then opens that emulator's adbd directly and lists no other device. Only the sharded run, which needs several serials in `--device`, still lists them all. The run's own emulators get `BAUKIT_QA_DETACH_GRACE_SECONDS` to return, then the run stops with `<serial> is <state> on adb` and `died before <flow>`. Other serials get `BAUKIT_QA_BOOT_TIMEOUT_SECONDS`, 360 by default, then the run stops with `adb still lists <serial> (<state>, not this run's)` and `<flow> did not start` without starting Maestro. When a Maestro run fails, the script prints every serial adb then lists in another state. `run-maestro.sh` also stops a Maestro run that makes no progress. It counts new output and any new or changed file under the debug directory as progress. When neither changes for `BAUKIT_QA_MAESTRO_STALL_SECONDS`, 300 by default, it stops the Maestro process group and fails with `<flow> made no progress for <n> s`, exit 124. A flow may wait longer than that on purpose, for example an `extendedWaitUntil` with `timeout: 600000` while the app seeds data, and Maestro prints nothing while one command waits. So before each run `mobile/scripts/qa/maestro-waits.py` reads the longest `timeout:` of any command in the flows the run passes, following `runFlow` files relative to the flow that names them, and the run gets that wait plus 60 s when that is more than the setting. The script prints which command set the wider window. One command is enough, because Maestro appends a line per command to `.maestro/tests/<run>/<flow>/logs/maestro.log` in the debug directory, and that file counts as progress. A `timeout:` that is not whole milliseconds, or a `runFlow` file that is missing or named by a variable, fails the run with exit 2 before Maestro starts. A sequential run applies the deadline to each flow, a sharded run to the whole run. The debug directory keeps the screenshots and `maestro-output.log`, a copy of Maestro's output.

## Step counts

Each step ends with `gate: <step> checked N, skipped M` and what it counted. It fails when it checked nothing or reported no count. A test step counts from the runner's report, a lint step counts the files it gets, and an install or build step says that it cannot count. The gate lists those steps at the end, and a cached step shows the counts of the run that passed.

`[quality.allow_empty]` in `baukit.toml` names the steps that may check nothing, with the reason. Remove an entry once the step has something to check:

```toml
[quality.allow_empty]
models = "no model under models/ yet"
```

A `step_<name>` function in `scripts/quality-gate.local.sh` calls `count`, for example `count tests scripts/a.test.py`, `count junit REPORT.xml`, `count checked 4 flows` or `count uncounted "builds the images"`. `python3 scripts/gate_counts.py` without arguments prints every form. `counted COMMAND` runs a script that appends such lines, without the leading `count`, to the file in `BAUKIT_GATE_COUNTS`.{% if context.web or context.mobile %} `run_node_tests NAME COMMAND...` runs a `node --test` command and counts its tests.{% endif %}

## Test inventory

The step `test-inventory` maps every test file to the step that runs it and fails on a file that no step runs. `scripts/test-inventory.toml` holds the template's entries. Put yours into `scripts/test-inventory.local.toml`:

```toml
[[run]]
step = "stack-flows"
files = ["e2e/flows/*.spec.ts"]
evidence = ["playwright test --config e2e/flows.config.ts"]
```

`evidence` is text that the code of the step has to contain, so the entry fails once the step stops running the files. `[[rust]]` covers a Cargo workspace, and `[[not_run]]` names `files` and a `reason`. `python3 scripts/test-inventory.py --list` prints each file with its step.

## Extension points

The template owns the files in `.github/workflows`, `scripts/quality-gate.sh` and the scripts it calls. Set these instead of editing them.

The workflows call two composite actions when the product has them. `.github/actions/product-setup/action.yml` runs right after checkout in every job of `ci.yml`{% if context.backend %}, `nightly.yml`{% endif %}{% if context.mobile %}, `native.yml`{% endif %}{% if context.web %}, `ui-explore.yml`{% endif %} that builds product code.{% if context.mobile %} The iOS job of `native.yml` runs it on macOS.{% endif %} Use it to install a tool or to give Cargo read access to a private repository. It must declare an optional input `key`, which gets the repository secret `PRODUCT_SETUP_KEY`. It gets no other secret. GitHub gives a pull request from a fork no secrets, so the action must also pass with an empty `key`:

```yaml
name: Product setup
description: Gives Cargo read access to the private inventory repository.
inputs:
  key:
    description: Deploy key, empty when the secret is not set.
    required: false
    default: ""
runs:
  using: composite
  steps:
    - if: {% raw %}${{ inputs.key != '' }}{% endraw %}
      shell: bash
      env:
        KEY: {% raw %}${{ inputs.key }}{% endraw %}
      run: sh scripts/install-deploy-key.sh
```

`.github/actions/product-artifacts/action.yml` runs last in the `strict-quality` job, also after a failed gate, and takes no input. Use it for uploads the template does not know. Only `ci.yml` calls it.

`quality.shell_lint_exclude` lists globs `shell-lint` skips, such as scanner fixtures that are no real scripts:

```toml
[quality]
shell_lint_exclude = ["backend/**/tests/fixtures/**"]
```

A `step_<name>` function in `scripts/quality-gate.local.sh` replaces the template step of that name. The step keeps its lane and its `after` dependencies from `--list-steps`. To add one, name the step in `[quality.waits_for]`. Here `rust-tests` starts after the product's own fast step `reap`:

```toml
[quality.waits_for]
rust-tests = ["reap"]
```

The wait ends when `reap` ends, passed or failed. A step of the fast lane cannot wait this way. Product steps run after the template steps of that lane, so call the extra work from the replaced function instead.
{% if context.backend %}
`scripts/setup.sh` writes `CARGO_TARGET_CACHE_PREFIX` to the root `.env` when `backend.image.target_cache_prefix` is set, as `<prefix>-<hash of the checkout path>`. Plain `docker compose build` then keeps one Cargo target cache per checkout. With the app name as prefix it shares the cache `scripts/docker.sh` uses. When `CARGO_TARGET_CACHE_PREFIX` is set in the environment, the script writes that value unchanged. It never replaces a value `.env` already has.

`scripts/openapi.sh` and `scripts/openapi-client.sh` run from any directory and read `openapi.schema` from `baukit.toml`. `openapi-client.sh` runs {% if context.web or context.mobile %}the pnpm version in `packageManager` of `{{ "web" if context.web else "mobile" }}/package.json`{% else %}a pinned pnpm version{% endif %}.

`migrations` fails on a changed, deleted or renamed migration that the base revision has, whether the change is committed or only in the working tree. New migration files pass.
{% endif %}{% if context.web %}
`quality.webkit_config` names the Playwright config `webkit-repeats` runs. Set it when the critical paths need the running stack:

```toml
[quality]
webkit_config = "e2e/playwright.stack.config.ts"
```

The path is relative to `web/`. The config must have the projects `webkit-desktop` and `mobile-safari`, match the specs in `quality.critical_paths`, and start the stack itself in `globalSetup` or `webServer`. The step then runs on the host network, because the loopback-only namespace hides the stack. If the config creates Docker networks, add `webkit-repeats` to `docker-network` in `[quality.resources]`.
{% endif %}
## Browser matrix

Tag a Playwright test with its purpose:

```ts
test('totals add up', { tag: '@logic' }, async ({ page }) => { /* ... */ });
test('sticky header stays visible', { tag: '@browser' }, async ({ page }) => { /* ... */ });
```

`@logic` tests check application behaviour and run on `desktop-chromium` only. `@browser` tests and untagged tests run on all four projects. The protected `qa-*.spec.ts` specs always run on all four projects, and the `spec-purposes` step fails when one of them carries `@logic`. Specs in `quality.critical_paths` run on both WebKit projects `quality.webkit_repeats` times with every purpose included, and the main WebKit pass skips them.

## Affected gate

`sh scripts/quality-gate.sh --affected <base>` compares the merge base of `<base>` and `HEAD` with the working tree, including untracked files, and runs a subset:

1. A changed file that matches a shared path runs the full gate, unless a `quality.affected` glob that lies inside that shared path also matches it. `scripts/seed.sh` lies inside `scripts/**` and `backend/Cargo.lock` inside `**/Cargo.lock`, but `backend/**` lies inside neither, and a glob equal to the shared path does not count. A file that matches a glob in `quality.docs_only` skips both checks and selects only the fast lane. The list is empty by default; name markdown there that no step reads, such as a CHANGELOG nothing packages.
2. A changed file that matches no glob in `quality.affected` runs the full gate.
3. Otherwise every matching glob adds its lanes or steps. With no changes, only the fast checks run.

The fast checks always run: the whole `fast` lane plus format, lint and typecheck steps in the other lanes, and `images`, which looks at the changed files itself and ends at once when no input of the image changed. A lane name selects every step in that lane. A step name selects that step. `web-e2e` selects the web build and Playwright, and `playwright:@tag` runs only Playwright tests with that tag. Selected Rust tests run with nextest for the changed crates and the crates that depend on them, found with `cargo metadata`. Selected Playwright runs use `--only-changed=<base>` unless a tag was chosen. Jest uses `--changedSince <base>` and Vitest uses `--changed <base>`. Android and Maestro run only when the mobile lane is selected. The affected gate skips coverage floors. The full gate still enforces them.

The shared paths are lockfiles, `package.json` files, `pnpm-workspace.yaml`, Rust toolchain files, `.cargo/`, every `migrations/` directory, `baukit.toml`, `limits.json`, `scripts/`, `Makefile`, `mise.toml`, `.github/`, `compose.yaml`, the OpenAPI document, `mcp-tools.json` next to it, every `openapi.consumers` file and every glob in `quality.shared`.

The gate prints the mode, the reason for each changed file and the step list before it runs anything. `baukit doctor` rejects globs with `..` and absolute globs. It runs `sh scripts/quality-gate.sh --list-steps` and rejects names that are no lane, step or token in that listing, so a step the product adds to its gate can be named here.

## Tiers

`sh scripts/quality-gate.sh` runs the full tier. `[quality.tiers] release_only` in `baukit.toml` lists steps of mode `selected` that are too slow for every merge, such as an emulator suite or a long scan. The full tier runs such a step only when a file changed since the merge base with `origin/main`, untracked files included, selects it through `quality.affected` the way `--affected` would, or when a change forces the full gate. Without a merge base, as on a detached release commit with no `origin/main`, it runs them all. `sh scripts/quality-gate.sh --tier release` runs every step. Run it before a tag. Passes from the result cache count, so a release run after a green full run on the same commit runs only what the full tier skipped. `--plan` prints the tier and lists each skipped step with the reason. `--affected` ignores the tiers. The gate exits with status 2 when the list names an unknown step or a step whose mode is not `selected`. Without the table the full tier runs every step.

## Budget

`quality.gate_budget_minutes` holds the target wall time for the full and the affected gate. New products start at 10 and 5 minutes, the small tier. Mid-size repositories set 20 and 10, large ones 30 and 15. At the end the gate prints whether it stayed within the budget. Over budget, it prints a warning with the lane that set the wall time and that lane's steps, slowest first. The gate doesn't fail over budget.

`[quality.lane_budget_seconds]` sets a budget per lane, for example `full = 600`. A lane that takes longer prints `gate: warning: lane <lane> took N s, over its 600 s full lane budget` next to the budget line. It fails the gate only with `enforce = true`, and the warning says which way it is set. The gate exits with status 2 on an unknown key, a budget that is not a positive integer or an `enforce` that is not a boolean.

## Disk floor

Before it runs a step, the gate checks the free space on the filesystem of the checkout and, when it differs, of Docker's data root. Below the floor it exits with status 2, prints the free GB and the floor, and lists the largest `target/` directories and `docker system df` reclaimable space. It never deletes anything. `[quality.disk] floor_gb` sets the floor, 40 GB by default, and `[quality.disk.step_floor_gb]` maps step names to higher floors, such as a step that starts a local Kubernetes cluster whose kubelet evicts pods when disk runs low. A run needs the highest floor among its planned steps. `BAUKIT_GATE_DISK_FLOOR_GB` overrides the floor for one run, and 0 turns the check off. `sh scripts/quality-gate.sh --step NAME` runs one step without the check.

## Result cache

On a clean tree the gate skips a step that already passed on the same inputs. A step's inputs are the tracked files that `--affected` would send to it: files whose `quality.affected` globs name the step, its lane or one of its tokens, files that match a shared path, and files that match no glob. Steps of mode `always` or `affected` take the whole tree. The key also covers `baukit.toml`, `scripts/quality-gate.sh`, `scripts/gate*.py`, `scripts/process_runner.py` and the run's `BAUKIT_*` settings, but not the worker, core, lock and log variables or the `BAUKIT_QA_DEVICE_OWNER_PID` the gate sets. A change that `--affected` would send to a step therefore always reruns it. The inputs come from the step's globs over the whole tree, not from the changed files, so a pass in an affected run counts for the next full run on the same commit. Steps that narrow their work in an affected run, such as `rust-tests` on a package subset or `web-unit` with `--changed`, also key on the mode, the resolved base, the tokens and the Rust packages. `scripts/gate_results.py` names them in `DEFAULT_SCOPED`, `[quality.cache] scoped` adds a forked step that reads the scope, and `scripts/gate_results.test.py` fails when a step function in `scripts/quality-gate.sh` reads the scope without being listed.

The key also holds the versions of the host tools. The gate runs each probe in `[quality.cache.probes]` once per run, in parallel, and puts its output in the key; a missing tool counts as `absent` and does not fail the gate. A step that probes rustc or cargo also keys on the name and version of the compiler cache, so a pass with kache never counts for a run without it. Without that table it probes Python, rustc and cargo (stable and nightly), node, corepack, Docker and the Android SDK build-tools and system images. `[quality.cache.step_probes]` maps a step to the probes it runs; a step without an entry uses every probe except those in `[quality.cache] opt_in_probes`, which go only into the keys of the steps that name them. `mise.toml` and the pinned `packageManager` are tracked files, so they are inputs already.

`--plan` marks a cached step with the commit and age of its pass, and the run prints `cached (passed at <sha>, <age>)`. A cached step counts as passed and takes no cores, locks or disk floor. A step that really runs still runs the steps it lists as `after`, because a cached step installs and builds nothing. Each pass is stored as one JSON file in `${XDG_CACHE_HOME:-$HOME/.cache}/baukit/gate-results/<repo id>/`, keyed by the host and path of the origin URL, so SSH and HTTPS clones share it, or by the git common directory, so all worktrees of one repository share it. The gate stores passes only, and only when the tree is still clean and on the same commit after the step. With uncommitted or untracked files it neither reads nor writes the cache and says why.

A cached pass means the step passed on identical inputs and tools, not that it ran now. Passes do not expire. A cached pass that turns out wrong is a bug in the key: add the input the step reads to the key. `[quality.cache] never` lists steps that read data outside the tree: new products list `secret-scan` (git history), `osv` and `cargo-deny` (advisory databases) and `migrations` and `ts-duplicates` (the base revision). The run ends with `gate: N of M steps came from the result cache` and writes the cached and stored step names to `cache-stats.json` in the log directory. The cache is off when `CI` is set, with `BAUKIT_GATE_CACHE=off`, and when `dependencies.baukit` is a path source, because the gate cannot see that checkout.

## Related settings

`[ports] keycloak_extra = [8181]` lists loopback Keycloak ports for realms the product reads but does not run, such as the hub's suite realm next to its own product realm. It has no default. Doctor accepts issuers of the form `localhost:<port>/realms/` on `ports.keycloak` and on each listed port, and rejects an empty list, zero, duplicates and ports that collide with another host port.

Doctor renders the template's step table for the declared capabilities and fails when `sh scripts/quality-gate.sh --list-steps` lacks one of its steps, such as `expo-doctor` in a mobile product. Product-only steps may be added freely.

`@baukit/sync-client` gives each sync request a deadline. `requestTimeoutMs` on `SyncTransport` defaults to 30000. Past it, the transport aborts the request and rejects with a retryable `SyncNetworkError`, so the next scheduler run opens a new connection.
