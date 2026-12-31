# Verification targets

Each target runs one `scripts/ci-gate.sh` step, the same command its CI job runs. Tools come from
`mise.toml` (`make toolchain`); the TLA+ jar comes from `deploy/tools.toml` and can be overridden
with `TLA2TOOLS_JAR`. [ADR 0027](adr/0027-verification-strategy.md) says which tool a property gets.

| Target | Step | What it proves |
|---|---|---|
| `make kani` | `kani` | Every `#[kani::proof]` in a crate with `cfg(kani)` code holds for all inputs within the bounds its doc comment states. Also fails when a [proof header](#proof-headers) is missing or no longer matches the code. |
| `make kani-full` | `kani-full` | The same for every crate at once. Runs nightly. |
| `make verus` | `verus` | The Verus proofs in `rust/verus` (V-01 to V-03, below), the proptests that compare each twin with production, and the Kani harnesses that prove the HLC and bucket twins equal to production. |
| `make proof-mutants` | `proof-mutants-full` | Every [declared mutant](#declared-mutants) makes its proof fail. Runs nightly. |
| `make mutants` | `mutants-full` | cargo-mutants in `rust/` and `cli/`: no [survivor](#survivor-policy) in a proof-guarded or `kernels/` file. Each night runs [part of the mutants](#nightly-rotation) and refreshes the timing file. |
| `make mutants-diff` | none | cargo-mutants on the lines this branch changed since its merge base with `origin/main`, with no time budget. |
| `make ts-mutants` | `ts-mutants-full` | Stryker in every TypeScript package with a `mutate` script, with the same survivor policy. Runs nightly. |
| `make ts-mutants-diff` | none | Stryker on the changed TypeScript lines, with no time budget. |
| `make models` | `models` | `models/check.sh`: each `models/<Name>/<Name>.cfg` passes TLC (deadlock checking off), and each `<Name>*_current.cfg`, which reproduces a bug in today's code, reports a violation. `BAUKIT_MODELS_SHARD=1/3` runs every third config, and hosted CI runs the three parts side by side. |
| `sh models/apalache.sh` | `models-inductive` | Apalache proves `IndInv` of JobLease and SyncPull inductive: it holds initially, every step keeps it, it implies the safety invariant, and a weakened `IndInv` fails. Runs nightly, and on pull requests that change `models/` or the guarded crates. |
| none | `policy-smt` | Z3 proves that no tenant Role admitted by the Kyverno RBAC policies, and no platform or chart role, grants a forbidden request, and that only `AllowPrivate` and operator endpoints reach private address space. Each check has a known-bad fixture that must fail. |
| `make fuzz` | `fuzz` | No fuzz target crashes within its `rust/fuzz/budgets.txt` seconds, else 30 s. |
| `make fuzz-long` | `fuzz-nightly` | The same for `FUZZ_SECONDS` per target (default 1800), growing the corpus. |
| `make contract-fuzz` | `contract-fuzz` | Schemathesis runs the stateless phases with every check and a fixed seed against the generated platform fixture backend, signed in as the Keycloak test user. `scripts/schemathesis/seed.sql` gives that user API tokens, connected clients and pending actions, and the dictionaries of `api.toml` pass their ids to the routes. `scripts/schemathesis/api.toml` configures the first run, which covers every operation except `DELETE /me` and `GET /me/erasures/{operationId}`. `scripts/schemathesis/erasure.toml` configures the second, which erases the account and fuzzes those two. The step fails when no valid request to an operation succeeds, for example because it answers only 401, 403 or 404, and when the second run can no longer erase the account because the first one lost the session. `api.toml` names the operations that this setup cannot reach, each with the reason. A schema-valid request that gets a 400 is a finding, unless a rule in `scripts/schemathesis/refusals.py` holds: each names one operation, one error code and one detail field, and checks that the request breaks a limit that JSON Schema cannot state, such as an expiry relative to now. Needs Docker. Runs nightly. `BAUKIT_CONTRACT_FUZZ_SEED`, `BAUKIT_CONTRACT_FUZZ_EXAMPLES` and `BAUKIT_CONTRACT_FUZZ_PHASES` override the defaults, and the reports land in `.ci-gate/contract-fuzz/api/` and `.ci-gate/contract-fuzz/erasure/`. The access token lives 300 seconds, so a first run that takes longer fails the step. |
| `make skill-evals` | `skill-evals` | Replays the `evals/` cases of the triage skills through `baukit observe` against a local server that plays the recorded Alertmanager, Prometheus, Loki and Tempo answers. Each report must name the planted cause and hold none of the planted personal data. Needs no cluster. Runs nightly. |
| `make skill-tasks` | `skill-tasks` | `scripts/skill_tasks.py verify` proves each task under `agent-skills/tasks/`: its checks fail on the untouched product and pass on the reference solution. It starts no agent. Needs cargo with clippy and rustfmt, Node with Corepack, Java, git and make. Runs nightly. |
| `make ui-explore` | `ui-explore` | Bombadil clicks and types at random in two generated web products, one of them signed out and signed in, and no property in `web/e2e/explore/` is violated. `BAUKIT_UI_EXPLORE_TIME` sets the time per product, `10m` by default. Traces land in `.ci-gate/ui-explore/`. Runs nightly. |
| `make sim-long` | `sim-long` | The `baukit-sim` JobLease, ErasureSaga, SyncPull and KeyRotation simulations hold their invariants on `BAUKIT_SIM_SEEDS` seeds (100000 by default), and a failing seed prints the `BAUKIT_SIM_SEED` that replays it. Runs nightly. [Simulation](guide/simulation.md) shows how to write one. |
| `make migrations-check` | `migrations` | New migrations pass squawk, cross-crate order matches `rust/migrations.toml`, every new file reruns cleanly, and the previous release's store tests pass on HEAD's schema. |
| `make workflows-audit` | `workflows` | actionlint and zizmor (auditor persona) report nothing of low severity or above, and every OIDC job is gated and publish-only. |
| `make vectors` | `vectors-regenerate` | Rewrites every `fixtures/**/generated-v1.json` from `scripts/vector-generators.toml`. |
| `make vectors-check` | `vectors` | The committed vectors match what the generators produce. |
| none | `twin-diff` | Each Rust kernel and its TypeScript twin return the same output for seeded random inputs, and every [regression fixture](#twin-differential-tests) still holds on both sides. |
| `make proofs-list` | none | Prints the Kani harness table with each harness's bounds. |
| `make verify` | kani, models, vectors, migrations, workflows | The pre-push set. `make ci` includes it. |

A proof covers only what its harness or model states. Read the bounds column before relying on one.

## Step counts and the test inventory

Every step of `scripts/ci-gate.sh` reports what it checked through `count` or `counted` in
`scripts/gate-count.sh`, and fails when it checked nothing. [Step counts](guide/quality-gates.md#step-counts)
describes the rule. It is the same for this repository and for products.

The step `template-duplicates` renders products with web and mobile apps and fails when jscpd finds a clone in
one. A product's `ts-duplicates` step would report that clone at the next bump, so move the shared template
code into one file.

The step `test-inventory` maps each test file to its step through `scripts/test-inventory.toml`. A new test
folder needs an entry there, and so does a template test that the fixture gate or a CLI test runs.
`sh scripts/ci-gate.sh --step test-inventory` names the orphans.

## Twin differential tests

`scripts/twin-diff` is a workspace crate that pairs Rust kernels with their TypeScript twins:

| Twin | Rust | TypeScript | Fixture format |
|---|---|---|---|
| `hlc` | `baukit_sync::hlc` `now_step`, `observe_step` | `@baukit/sync-client` `nowStep`, `observeStep` | `fixtures/sync/hlc-generated-v1.json` |
| `pull` | `baukit_sync::horizon` `check_pass_position`, `page_pass_horizon_at` | `@baukit/sync-client` `checkPassCursor`, `pagePassHorizon` | `fixtures/sync/pull-pass-v1.json` |
| `erasure` | `baukit_erasure::ErasureOutcome` and its status code | `@baukit/api-runtime/erasure` `erase()` | `fixtures/erasure/receipts-v1.json` |

The binary generates cases from a fixed seed, computes the Rust output, and pipes the inputs to
`scripts/twin-diff/replay.mjs`, which runs them through the built packages' `dist/`. On the first
difference it shrinks the case, prints the seed with both outputs, writes the case to
`fixtures/<area>/regressions/<twin>-seed-<seed>-case-<index>.json` in the twin's fixture format and
exits 1. Commit that file with the fix: the step replays every regression fixture through both
sides before the random cases, and the crate's tests and the twins' vitest suites replay it too.

Run it with `sh scripts/ci-gate.sh --step twin-diff`. It builds `@baukit/sync-client` and
`@baukit/api-runtime` unless the gate's `ts-check` already did. To try more inputs, run the binary
with other values:

```sh
cargo run --manifest-path rust/Cargo.toml -p baukit-twin-diff -- --seed 7 --cases 100000
```

A new twin implements the `Twin` trait in `scripts/twin-diff/src`, adds a branch to `replay.mjs`, and
has its vector test load `fixtures/<area>/regressions/<twin>-*.json` next to its shared vectors.

## Protocol events in production

The steps a TLA+ trace spec checks also reach production traces. `trace_event!` and
`protocol_event!` in `baukit-trace` add a `baukit.protocol` span event in every build, with the
attributes `protocol.model`, `protocol.node`, `protocol.event` and one `protocol.<key>` per field.
Fields hold states and counts, never ids. The NDJSON sinks that `models/trace-check.sh` reads exist
only with the `trace-validation` feature, which stays test-only: `baukit check trace-build` fails a
`Dockerfile` or workflow that sets `BAUKIT_TRACE_VALIDATION`. `baukit check model-traces` fails on
an emitted event no trace spec matches, on a spec event nothing emits, and on an action of `Next`
with neither a mapping nor a `\* trace: not observed (reason)` comment. A production trace keeps
the events only when the sampler keeps its span; see the
[sampling contract](adr/0029-observability-contract.md).

## Proof headers

Every `#[kani::proof]`, and every function whose doc comment has a paragraph starting with a `K-`,
`V-` or `P-` id, is a proof and carries this header:

```rust
/// K-05: refreshes are at least one cooldown apart.
/// Bounds: every `u64` input, no loops.
/// Guards: baukit_auth::kernels::jwks_refresh_allowed
/// Mutant: crates/baukit-auth/src/kernels.rs: `>= cooldown` -> `> cooldown`
```

- `Guards: crate::module::function` names the production function the proof runs. A method is
  `crate::module::Type::method`. Write the path of the file that defines it, not of a re-export. One
  line names one function, and a proof can have several lines.
- ``Mutant: FILE: `old` -> `new` `` names a change the proof must catch. `FILE` is relative to
  `rust/`. `old` occurs exactly once in the guarded functions of that file, comments not counted.
  Neither text contains a backtick. One line is one mutant, and a proof can have several.
- `Bounds:` is required on Kani harnesses.

Each `Guards:` and `Mutant:` stays on one physical line. A fuzz target that claims an id puts the
header in the `//!` docs of its file. The mutants of a Verus twin change the production kernel, so
its equivalence tests catch them, not Verus.

`python3 scripts/list-proofs.py --check` fails on a missing or malformed line, on a `Guards:` path
that names no function, and on a mutant whose `old` text is gone or no longer unique.
`scripts/proof_headers.py` is the parser. `baukit check proofs` applies the same grammar to products,
where paths are relative to `backend/`.

Each model and each check in `deploy/platform/lint/policy-smt` carries the same header with an `M-` or
`S-` plan id. A model is `models/<Name>/<Name>.tla` or another module in that directory that declares
variables. Trace specs and `models/lib` are none. Paths there are relative to the repo root,
`Guards:` names a file or directory, and `Mutant:` names a change to the model, the check or the
guarded code. A model's mutant runs against `<Name>.cfg`. If another config catches it, name that one at
the end of the line, without `.cfg`: ``Mutant: models/Lease/Lease.tla: `old` -> `new` with Lease_two_fixed``.
A model puts the header in `\*` comments, a check in its module docstring. Both parsers
report a missing header. A product's models need the header too, without a plan id.

A model may have more lines, each in one `\*` comment:

| Line | Meaning |
|---|---|
| ``Omits: path/to/file::function (reason)`` | the model leaves this function out on purpose |
| `Actor: slot in Slots "Runner slot" does Claim, Finish owns held` | who takes which actions and holds which variables. `in Set`, and one of `does` and `owns`, may be left out |
| `Store: db "PostgreSQL" table job_outbox has status, attempts` | which variables a store holds. `table` may be left out |
| `Ghost: writes` | variables that only the properties read |
| `Hide: clock` | variables a diagram leaves out |
| `States: status`, `States: held[s] for s in Slots`, `States: phase = <expression>` | what a state diagram shows |
| `Scenario: reclaim "A second slot takes the job" with Lease_current via Claim, Expire: <goal>` | a run worth showing that ends where the goal holds. `with` a config and `via` some actions may be left out |

A line that starts with one of these words and breaks the grammar fails, and so does an `Omits:` line
without a reason, or one that names no file or no function in it. Nothing checks yet that the other
lines name real variables, actions and sets. A mutant's old text must not occur in such a line, because
it has to be unique in the file.

Both test suites read `fixtures/proof-headers/cases.json`, so add a case there when you change the
grammar.

## Declared mutants

`scripts/proof-mutants.py` copies the repository to `rust/target/proof-mutants`. `--root DIR` names another Cargo workspace. It runs each
proof there on unchanged code, then once per `Mutant:` with that change applied. The run fails when
a proof still passes with its mutant. It also fails when the proof doesn't hold without one, when a
mutant doesn't compile, when no test matches the proof, and when a run times out.

- `python3 scripts/proof-mutants.py K-05 windows_never_over_admit` runs the proofs with these ids or names.
- `--changed-since origin/main` runs the proofs whose own file or guarded files changed.
- The gate step `proof-mutants` uses `--changed-since` with the base of `--affected` or of the pull
  request. A gate run without a base compares with the merge base of `HEAD` and `origin/main`, as the
  pull request would. The nightly `proof-mutants-full` runs them all.
- Each model and SMT check runs too. `M-01` runs the mutants of one model, and `--changed-since`
  selects a model when a file in its directory or `models/check.sh` changed. It selects an SMT check
  when a file next to it, a guarded file, a mutated file or the exported egress tables changed.
- A model catches a mutant only with a violated invariant or property and TLC's exit status 12 or 13.
  A deadlock, a parse error, a crash and a timeout are errors. An SMT check catches one only with a
  counterexample. A changed policy pin is none, because it says nothing about the property.
- A mutant of `baukit-egress` runs the crate's table export first, because the check reads the tables.
- If a test proof writes traces, `models/trace-check.sh` must accept them. P-15 fails only there.

Every Kani harness needs a `kani::cover!` on a case the proof is about. The `kani` and `verus` steps
fail when a harness has none, or when Kani can't reach one, because the assumptions then rule out
the inputs the proof should check.

## Mutation testing

`scripts/mutants.py` runs cargo-mutants (pinned in `mise.toml`) and Stryker (pinned in
`typescript/tools/mutation`, a project with its own lockfile, because Stryker's Babel 8 would
otherwise satisfy the Babel 7 peers of the React Native tooling in the workspace). `rust/.cargo/mutants.toml` and `cli/.cargo/mutants.toml` set the test
tool to nextest and the timeout multiplier. `typescript/stryker.config.json` sets the Vitest runner
and incremental mode; each package with a `mutate` script runs it through the turbo task `mutate`.
Its tests run about five times slower under Stryker, so `typescript/vitest.mutation.config.ts` gives
each of them 30 seconds instead of Vitest's 5. Stryker stops a hanging mutant by its own timer.

The gate steps `mutants` and `ts-mutants` run on every change in their workspaces:

1. They list the mutants of the lines changed since the base of `--affected`, the pull request, or
   else the merge base with `origin/main`. cargo-mutants lists them with `--in-diff`. Stryker has no
   listing, so the TypeScript estimate multiplies the changed source lines by the mutants per line of
   the last full run.
2. They multiply the count by the seconds per mutant in `.ci-gate/mutants/timing.json`. For Rust,
   any covered nightly shard is enough, and each package has its own number. A package that the shard
   has no mutant of gets the mean of the others.
3. An estimate within `later` of `[quality.mutants_budget_seconds]` in `scripts/ci-gate.toml` runs
   those mutants. A larger estimate runs nothing, prints `deferred to nightly` with the make target
   that runs the diff by hand, and the gate shows the step as `not tested`.

Without the timing of a full run, the steps test changed lines until the budget is used up:
`first_run` until a run has tested a mutant, then `later`. Proof-guarded and `kernels/`
files go first. The run stores the timing it measured, prints how many are left, and keeps what it
tested in `.ci-gate/mutants/progress.json`, so the next run continues with the rest. `ts-mutants`
counts in files, because Stryker has no listing. A run that ends before the first mutant prints
`0 mutants tested` with the reason, and the gate shows it as `not tested`. The second such run in a
row fails. A mutant that does not compile is no verdict, so it does not end the row.

`mutants` first builds the unmutated tests of the first package, for up to `build` seconds outside the
budget. The next run goes on with a build that took longer. Such a run is `not tested` and counts for the row
only when the build finished no crate.

The budget of `mutants` starts once the first cargo-mutants call has run the tests without a mutant.
The step prints how long they took. It stops them after `build` seconds and names them as the reason
why it tested nothing, and such a run counts for the row. The PostgreSQL server before them has the
same limit. In later calls the tests without a mutant count against the budget. For `ts-mutants`
everything counts, also Stryker's first test run.

All checkouts on a host share this build,
in `~/.cache/baukit/mutants/baukit`, under the size limit that
[manifest.md](guide/manifest.md#qualitymutants_budget_seconds) describes. A gate that finds another
one using it tests nothing, at once, and says so. `BAUKIT_MUTANTS_TARGET_DIR` and
`BAUKIT_MUTANTS_USE_WORKSPACE_TARGET` keep the build in one checkout.

The nightly jobs on main save their timing file to the Actions cache, and the pull request job
restores the newest one, so hosted runs use the last nightly's timing. Before the first nightly
there is no cache entry and the steps work within the budget. Locally the file comes from `make mutants` or
`make ts-mutants`; the gate deletes only the top-level logs in `.ci-gate/`, so it survives runs.

In `rust/` the mutants face the same tests as in `scripts/rust-tests.sh`: the ignored ones run, and
the crate features of `scripts/rust-test-features.py` are on. So the steps need Docker. One
PostgreSQL server starts with the first test run, counts against the budget, and goes when the
script ends, is interrupted or is killed. A run that tests no Rust mutant starts none. Each package
gets its own cargo-mutants call, because cargo tests a mutant with only its package selected, and
the features of another package would fail that build.

`trace-validation` is not in that feature list, because the `model-traces` step runs its tests. A
mutant in code behind it is therefore never compiled, and cargo-mutants reports it as missed. When a
mutant survives in a proof-guarded or `kernels/` file that has such code, the script tests that
mutant again with the feature on, and the second result counts. It survives only when both runs miss it.

Many crates are tested from the crates that use them. So the mutants that a package's own tests miss
face the tests of every package in the workspace, in one more cargo-mutants call with the features
of all packages on. cargo-mutants measures the test timeout of that call on those tests, so a slow
workspace does not turn missed mutants into timeouts. Only a mutant that both calls miss survives.
Within the budget of the `mutants` step these mutants go last. The step names each one it had no
time for as `not tested against the workspace`, and the next run tests them. `cli/` is one
package, so it has no second call.

`scripts/shared-server.sh` holds the servers that all tests of a run share: one PostgreSQL server, and
one Keycloak server from the first package that starts Keycloak on. Tests that each start their own
Keycloak do so at the same time and add minutes to every caught mutant. Redis is not shared, because a
test that is killed keeps its database, and a server without a free one would fail every later mutant.

A mutant's run stops at its first failing test, but waits for the tests that already run. The `mutants`
profile in `rust/.config/nextest.toml` therefore starts tests that sit through real time limits last. Add
a test there when it takes 20 s or more and faster tests of its package catch most mutants.

A failing test catches a mutant only when that test also passed without it. The tests share their
servers, so a test that leaves a role behind can pass in the baseline of cargo-mutants and fail for
every mutant after it. After each call the script therefore runs the tests that failed
on the unmutated code, against the same server. They run alone five times. Then the call's whole
suite starts in its usual order, so they also run once next to all other tests. It ends as soon as
each of them has a result. Then they run alone up to 100 times more, within a tenth of the time that
their mutants took, a minute and the time limit. A test that fails in any of these runs is named and
fails the run. A mutant that no other failed test caught gets no verdict, its shard does not count
as covered, and the next `mutants` run tests it again. The check may pass the time limit by four
minutes, because it first builds the crate without its mutant. When it is cut off, a mutant keeps
its verdict only if one of its failed tests had passed in both the first five runs and the run next
to the others.

A flaky test can still pass all these runs and count as the one that caught a mutant. A test that
fails once in ten runs passes the five in 59 % of the cases, and further runs lower that. One that
fails only next to another test gets a single run there. So a caught mutant means that a test failed
with it and never failed in at least six runs without it.

A build that fails because the disk is full gives no verdict and fails the run. The script finds it
by the text `No space left on device` in the log.

A build or test run that a signal ended, or that exits with a code that says nothing about the
mutant, such as nextest's 102 for a workspace it cannot read, gives no verdict and fails the run. A
mutant that does not build counts as done only when the unmutated code builds. A later mutant of the
same call that built shows that. For the mutants after the last one that built, the script builds
the unmutated code once.

When no test passes in the unmutated run of cargo-mutants, no mutant of that call gets a verdict. The
run fails and its shard does not count as covered.

cargo-mutants runs in a copy of the repository, because tests
read `fixtures/`, `models/` and `templates/` outside the Cargo workspace. The copy keeps symlinks
and file modes, and the CLI's policy tests use the pinned tools of the checkout, which the step
installs. Each shard of a full run has its own copy and build directory under
`<workspace>/target/mutants`, and the run deletes them when it ends. `make mutants-diff` and the
`mutants` step share one copy and one build with all checkouts on the host, in
`~/.cache/baukit/mutants/baukit`. Another rustc version or another `RUSTC_WRAPPER` empties that build. Without
`RUSTC_WRAPPER` in the environment the script uses sccache when it is installed. `make mutants`, `make
mutants-diff` and `make ts-mutants` lease a `docker-heavy` slot when `BAUKIT_HEAVY_SLOT_DIR` is set.
Results land in `.ci-gate/mutants/`, Stryker reports in each package's `reports/mutation/`.

### Nightly rotation

A night has no time for every Rust mutant. `scripts/mutants.py` splits the mutants of each package
into `NIGHT_SHARDS` shards. Each of the twelve nightly jobs runs one of them. The UTC date alone picks
the shard, so a cycle of consecutive nights on the same code tests every mutant once. A commit that
adds or removes mutants moves the borders between the shards, so a mutant can wait for the next
cycle. The job log names the shard and the nights in a cycle.

Hosted nightly runs sized the shards. At 18 shards a job tested two thirds to four fifths of its
shard's own-package mutants in 330 minutes and none of the 90 to 140 that its packages missed and
that then face the whole workspace, at several minutes each. 144 shards make a shard an eighth of
that size. Twelve jobs hold twelve of the 20 hosted runners a free account runs at once, so pull
requests still get runners at night. Raise `NIGHT_SHARDS` when the job log shows shards near the
limit.

Nine jobs a night test only the mutants whose survival fails the run, in proof-guarded and
`kernels/` files. They have a rotation of their own with `CRITICAL_NIGHT_SHARDS` shards and a limit
of 15 minutes, because the job ends after 25, its setup takes up to five, and a check at the limit
may still end. Each shard holds mutants of one package. `CRITICAL_SECONDS` names what the unmutated
run and one mutant cost per package on a hosted runner, and a package with slow tests gets smaller
shards. `CONFIRMATION_SHARE` adds the run of the caught mutants' tests without them, which takes up
to 0.7 times the unmutated run and its build. The job log prints how long the slowest shard should
take. Raise `CRITICAL_NIGHT_SHARDS` when that comes near the limit, and update `CRITICAL_SECONDS`
when the tests of a package become slower.

At most six of the nine run at once, set with `max-parallel` in `nightly.yml`, because the night already
holds 18 of the 20 runners at its peak and other runs need some. The other three wait for a runner of the
six. The 25 minutes count from the start of a job, so waiting costs it nothing. All nine end within 50
minutes of the first start, before the slowest nightly job may.

A job stops by itself before GitHub's time limit. Such a shard, and one in which cargo-mutants fails
in a package, prints that it does not count as covered, fails the job and stores no timing. The
date does not make up for it: run the shard by hand with the printed command, or wait a cycle. A
shard with survivors is covered, and fails the job when the [policy](#survivor-policy) says so.

`BAUKIT_MUTANTS_SHARD=N make mutants` runs one shard. `make mutants` without it runs every mutant.

### Nightly Stryker shards

Four nightly jobs run `ts-mutants-full`, each on its share of the packages. `STRYKER_SECONDS` in
`scripts/mutants.py` holds the measured seconds per package, and the packages are dealt out by them.
Stryker is incremental: it tests only mutants whose code or tests changed since the saved result.

Each job uploads the results of its packages as the artifact `stryker-incremental-<shard>`, and the
next night starts from the newest artifact that holds a package. The results are not in the Actions
cache, because GitHub evicts entries once the cache of the repository is over its size limit. The
step "Restore the results of earlier nights" prints which packages start from nothing.

A shard stops after `STRYKER_SHARD_LIMIT_SECONDS`, before GitHub's time limit. Stryker then saves the
mutants it has tested. The job fails and prints `NOT FINISHED` with each package it did not finish,
and the next night tests the rest. The job summary has the counts per package and the first
survivors. The log lists every survivor of the finished packages.

### A red night

The job `report-run` of `nightly.yml` keeps one issue, "The nightly run is red". A scheduled run with
a failed, cancelled or timed-out job opens it or comments on the open one with the job ids and a link
to the run. The next green run closes it. A fuzz crash has its own issue, "Nightly fuzzing found a
crash", and opens no second one. Manual runs and forks never write the red-run issue.

### Survivor policy

`scripts/mutant-survivors.py` reads the cargo-mutants `outcomes.json` and Stryker `mutation.json`
files of a run. A survivor is a mutant no test caught: missed by cargo-mutants, `Survived` or
`NoCoverage` in Stryker. A timeout is listed as a timeout and fails nothing. The run fails on a survivor in a file that holds a
function some [proof header](#proof-headers) guards, or in a file under a `kernels/` directory. Every
other survivor is listed and passes. There is no score threshold, because `exclude_re` entries would
game it.

## Verus

`rust/verus` holds verified twins of three production kernels. Verus proves each theorem for
traces of any length, where Kani stops at its unwind bound.

| ID | Twin | Production | Proven |
|---|---|---|---|
| V-01 | `hlc.rs` `replay` | `baukit_sync::hlc` `now_step`, `observe_step`, `HybridLogicalClock::{now, observe}` | Timestamps strictly increase and exceed the starting state. The final `wall * 1000 + counter` is at most `max(start, (max_physical + max_drift) * 1000 + 999)` plus the number of calls, so the wall clock passes `max_physical + max_drift` only by counter roll-over, 1 ms per 1000 calls. |
| V-02 | `bucket.rs` `replay` | `baukit_ratelimit::kernels::bucket` `refill`, `admit`, and the entry update in `InMemoryRateLimitStore::check_at` | For one key with a fixed scaled quota, starting full at `t0`: admitted cost is at most `capacity + rate * (t - t0)`, `t` the latest request time. Out-of-order times count as no refill, as in production. |
| V-03 | `pull.rs` `page_progress_and_no_skip` | `baukit_sync::pull::merge_pull_page` | Given table reads that honour `(revision, id) > after`, `revision <= hi` and `LIMIT limit` with `limit >= 1`: the page sets `more` and moves `next` strictly past `after`, or clears `more` and returns `after_revision(hi)`. Every window row is in the page or above `next`. |

The twins use the production integer types and the same checked and saturating arithmetic,
written as explicit range checks Verus can reason about. Two links keep them honest:
`rust/verus/equivalence` runs proptests over random and edge-case inputs for all three twins, and
Kani harnesses that prove twin and production equal: HLC `now_step`, `observe_step`, `encode` and
`decode` over unconstrained `i64`; bucket `refill` and `admit` at rates 0, 1, 7 and `u64::MAX`
with the other inputs `<= 15` or `u64::MAX`. The pull merge has no Kani harness: CBMC needs more
than 8 GB on the production `Uuid` byte comparison and sort even for two one-row tables, so its
link is the proptest (4096 cases).

### Layout

The plan offered two layouts. (a) puts the production kernels inside `verus!` and depends on
`vstd`. vstd's erased build compiles on MSRV 1.95 and passes `cargo deny`, so (a) was possible.
I chose (b), a twin outside the main workspace, because (a) adds a `0.0.0` pre-release proc macro
(`verus_builtin_macros` on a forked `syn`) to the build of every product that uses `baukit-sync`
or `baukit-ratelimit`, and moves weekly with each Verus release. The twin has its own
`[workspace]` and `Cargo.lock`, so none of that reaches `rust/Cargo.lock`.

### Running it

`make verus` runs the gate step. Verus comes from `mise.toml` (`http:verus`, release zip pinned
by sha256, z3 bundled inside it) and needs the pinned rust 1.100.1 toolchain. For the proofs alone:

```sh
cargo verus verify --manifest-path rust/verus/Cargo.toml
```

A Verus release bump changes the `vstd` pin in `rust/verus/Cargo.toml`; `cargo verus new` prints
the matching one.

## Kani harnesses

`python3 scripts/list-proofs.py` generates this table from the harness doc comments, and
`make proofs-list` prints it. The V-01 and V-02 rows are the equivalence harnesses in
`rust/verus/equivalence` that tie each Verus twin to production code.

| ID | Crate | Harness | Bounds |
|---|---|---|---|
| K-07 | baukit-auth | `well_formed_bytes_matches_the_token_shape` | inputs of 0 to 8 bytes, a 4-byte secret, unwind 9. |
| K-25 | baukit-auth | `a_spend_fits_iff_the_exact_sum_is_within_the_limit` | every `u64` spent, `u32` units and non-zero `u32` limit, no loops. |
| K-05 | baukit-auth | `refresh_allowed_spaces_attempts_by_the_cooldown` | every non-zero `u64` cooldown, optional `u64` last attempt and `u64` now, no loops. |
| K-06 | baukit-auth | `claims_time_valid_matches_exact_window` | every `i64` exp, nbf, now and skew, no loops. |
| K-08 | baukit-auth | `constant_time_eq_matches_equality` | two byte strings of 0 to 8 bytes, unwind 9. |
| K-13 | baukit-core | `check_expiry_bounds` | all `u64` triples, no loops. `Ok` implies `now < expires <= now + max_ahead` with the sum taken in `u128`. |
| K-14 | baukit-core | `parse_expires_accepts_only_canonical_text` | ASCII strings of 0 to 4 bytes, unwind 8. An accepted expiry is non-empty decimal digits without a leading zero whose value matches the text. |
| K-14 | baukit-core | `base64url_anchor_rejects_foreign_bytes` | ASCII strings of 0 to 4 bytes, unwind 8. Every accepted string is non-empty and uses only the base64url alphabet, so `\n`, `=` and `+` never pass; the round-trip check itself runs in the unit tests. |
| K-24 | baukit-data-subject | `placement_keeps_every_part_within_the_limit` | part, record and limit below 2^20 bytes, no loops. |
| K-03 | baukit-egress | `ipv4_public_matches_spec` | every `u32` address, no loops. |
| K-03 | baukit-egress | `ipv6_public_matches_spec` | every `u128` address, unwind 17. |
| K-03 | baukit-egress | `public_only_permits_matches_spec` | every `u32` address, no loops. |
| K-04 | baukit-egress | `ipv4_mask_has_prefix_leading_ones` | prefix 0 to 32, no loops. |
| K-04 | baukit-egress | `ipv6_mask_has_prefix_leading_ones` | prefix 0 to 128, no loops. |
| K-23 | baukit-erasure | `deletion_outcome_ok_only_for_2xx_or_missing_404` | every `u16` status, both body answers, no loops. |
| K-22 | baukit-erasure | `fence_matches_truth_table` | every fence row and `i64` login time, no loops. |
| K-18 | baukit-integrations | `token_length_gate_admits_only_43_characters` | inputs of 0 to 44 characters, no loops. |
| K-17 | baukit-jobs | `stale_attempt_never_holds_the_lease` | two worker ids, claims below 4, `u8` instants (the predicate is generic over the instant type, so this covers ordering without jiff's internals). Worker ids are 8 bytes, so the string compare unwinds at most 9 times. |
| K-12 | baukit-ratelimit | `window_bounds_contain_now` | `now` is an `i16` and `duration` is `u8 + 1`, both widened to `i64`. Full `i64` and `i32`/`u16 + 1` each exceeded 10 minutes in CBMC. The proptest `window_properties::window_bounds_contain_now` samples all of `i64`. No loops. |
| K-11 | baukit-ratelimit | `admit_keeps_tokens_in_bounds` | every `u64` input, no loops. |
| K-01 | baukit-ratelimit | `forwarded_selection_ignores_client_controlled_entries` | lists of 0 to 6 IPv4 or unparseable entries, hops 0 to 4, unwind 8. |
| K-02 | baukit-ratelimit | `forwarded_selection_is_peer_or_trusted_entry` | lists of 0 to 6 IPv4 or unparseable entries, hops 0 to 4, unwind 8. |
| K-19 | baukit-ratelimit | `ip_bucket_groups_exactly_by_prefix` | every pair of 128-bit addresses, prefix 0 to 128, no loops. |
| K-15 | baukit-suite | `signature_window_is_symmetric_without_overflow` | every `i64` timestamp and now, no loops. |
| K-16 | baukit-suite | `native_scheme_is_own_or_opted_in_dev` | ASCII schemes of 0 to 7 bytes, own scheme of 0 to 3 bytes, unwind 8. |
| K-21 | baukit-suite | `an_encoded_segment_cannot_leave_its_slot` | 3 bytes, unwind 12. |
| K-21 | baukit-suite | `any_single_char_segment_stays_in_its_slot` | one char, unwind 12. |
| K-20 | baukit-suite | `an_organization_subject_is_always_the_token_organization` | every optional token organization and named `u128` UUID, no loops. |
| K-09 | baukit-sync | `now_step_advances_within_bound` | components within 4 of zero or their maximum, no loops. |
| K-09 | baukit-sync | `observe_step_respects_drift_bound` | components within 4 of zero or their maximum, drift below 4, no loops. |
| K-10 | baukit-sync | `encode_round_trips_and_order_is_lexicographic` | components within 4 of zero or their maximum, no loops. |
| V-02 | verus | `admit_equivalent_rate_zero` | rate 0; tokens, elapsed time, capacity and cost each `<= 15` or `u64::MAX`. |
| V-02 | verus | `admit_equivalent_rate_one` | rate 1; tokens, elapsed time, capacity and cost each `<= 15` or `u64::MAX`. |
| V-02 | verus | `admit_equivalent_rate_seven` | rate 7; tokens, elapsed time, capacity and cost each `<= 15` or `u64::MAX`. |
| V-02 | verus | `admit_equivalent_rate_max` | rate `u64::MAX`; tokens, elapsed time, capacity and cost each `<= 15` or `u64::MAX`. |
| V-01 | verus | `now_step_equivalent` | none, straight-line code over unconstrained `i64`. |
| V-01 | verus | `observe_step_equivalent` | none, straight-line code over unconstrained `i64`. |
| V-01 | verus | `codec_equivalent` | none, straight-line code over unconstrained `i64`. |

## Known gaps

- `scripts/migrations-old-binary.sh` covers the crates in `rust/migrations.toml` with the tests of the
  previous release. Those tests start on an empty database, so nothing checks how old code reads
  rows that a new migration rewrote.
- Suite receivers still accept live deliveries signed only with v1. They refuse `x-suite-replay`
  without `x-suite-signature-v2`. Refusing every v1-only delivery waits until all peers send v2.
  See `docs/migrations/suite-correctness-hardening.md`.
- The pull page merge has no Kani equivalence harness. CBMC runs out of 8 GB on the production
  `Uuid` compare and sort even for two one-row tables. `merge_matches_production` in
  `rust/verus/equivalence/src/pull.rs` compares twin and production over 4096 proptest cases
  instead. Verus proves V-03 itself without a bound.
- K-12 runs at reduced width. `now` is an `i16` and `duration` a `u8 + 1`, because wider types
  took more than 10 minutes in CBMC. The proptest `window_properties::window_bounds_contain_now`
  samples the full `i64` range.
- K-18 proves the length gate only. CBMC cannot bound the base64url decoder, so the
  `oauth_state_parse` fuzz target checks canonical acceptance at 43 characters.
- K-21 works per byte. The harnesses cover every 3-byte string and every single `char`. The
  encoder maps bytes one at a time, so longer segments follow, and whole-segment proptests in
  `baukit-suite` cover them directly.
