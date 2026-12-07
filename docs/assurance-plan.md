# Assurance plan: trace validation, operability, compliance, policy hardening

Status: proposed, 2026-11-30. Base: `main` at `50b556e7` (v0.34.1).

This plan has six workstreams. Each ends in a `baukit check` rule, a gate step or a template change, so
the 13 products get it by bumping baukit rather than by copying files.

| ID | Workstream | Ends in |
|---|---|---|
| TV | TLA+ trace validation: the code emits traces, TLC checks them against the models | gate step `model-traces`, `baukit models` CLI, product `models/` scaffold |
| OB | Operability contract: logs, metrics and traces at fixed places, enforced | `baukit check` rule `operability`, `baukit-test` conformance helpers, runtime fixes in crates |
| CP | Compliance baseline: control catalog, evidence, missing controls | `compliance/` catalog, `baukit evidence`, new crate `baukit-audit`, templates |
| KY | Kyverno hardening: more security and reliability policies | policies in `deploy/platform/kyverno-policies/`, chart fixes |
| KL | Kyverno evaluated locally before anything deploys | `make policies`, mise task `policies`, gate step `kyverno-policies`, `baukit policy check` |
| PV | Product verification: products prove their own critical kernels, and only those | agent skill `baukit-critical-proofs`, `baukit check` rule `proofs`, declared-mutant runner, strict-profile `kani` lane |

Decisions D1 to D5 were taken on 2026-11-30 and are folded into the tasks. The order I recommend is KL,
then TV-1 to TV-4 and OB-1 to OB-3 in parallel, then KY, then CP. KL is
small and makes KY cheap to iterate. CP is the largest, and its first slice (SBOM, CVD, incident timers)
has a legal deadline that already passed, so it starts early even though most of it comes last.

## What exists today

I read the repo before planning. These facts shape the tasks below.

- `models/` has eight TLA+ models (M-01 to M-08). `models/check.sh` runs TLC on `<Name>.cfg` (must pass)
  and `<Name>*_current.cfg` (must report a violation). Each model is paired with a random state-machine
  test that drives the real code with the same actions, for example
  `rust/crates/baukit-jobs/tests/postgres_state_machine.rs` (P-10, JobLease). Nothing connects a run of
  that test to the model. The pairing is a README table.
- `deploy/tools.toml` pins `tla2tools` 1.7.4. That release lacks the depth-first state queue
  (`StateDeque`) that trace validation uses to stay fast. It ships only on the 1.8.0 line, which is still
  a pre-release.
- None of the 13 products (`bauvisite`, `eigenruhe`, `hebkit`, `heldengang`, `kassensturz`,
  `laufbefund`, `leitbild`, `lesezeichen`, `pruefstand`, `redemut`, `schlauzug`, `schluesselbund`,
  `tiefgang`) has a `models/` directory.
- `docs/platform/telemetry-spec.md` and ADR 0029 fix metric names, log fields and trace propagation.
  `baukit-http` sets `x-request-id`, extracts `traceparent` and records HTTP metrics. Instrumentation
  outside HTTP is uneven:

  | Crate | spans | log calls | metric calls | trace context carried |
  |---|---|---|---|---|
  | `baukit-jobs` | 0 | 13 | 18 | no, `job_outbox` has no trace column |
  | `baukit-egress` | 3 | 4 | 8 | span yes, outbound `traceparent` not injected |
  | `baukit-suite` | 0 | 14 | 12 | no |
  | `baukit-events` | 0 | 0 | 0 | envelope has no trace field |
  | `baukit-sync` | 0 | 0 | 0 | no |
  | `baukit-erasure` | 0 | 5 | 0 | no |
  | `baukit-data-subject`, `-credential-vault`, `-integrations`, `-resilience` | 0 | 0 | 0 | no |

  A request that enqueues a job therefore loses its trace at the outbox, and a third-party call made
  from that job starts a new trace at the provider.
- The TypeScript side has no client telemetry. `@baukit/api-runtime` accepts a `traceparentProvider`,
  and no template wires one. Web and mobile templates capture no unhandled errors.
- `baukit check` (ADR 0013) already runs ast-grep rules from `lint/ast-grep/rules/`. It is the place for
  the operability linter.
- Kyverno 1.20 CEL policies live in `deploy/platform/kyverno-policies/`: 24 `ValidatingPolicy`, one
  `ImageValidatingPolicy` and one `GeneratingPolicy`, each with a `kyverno test` suite. The upstream PSS
  `restricted` chart runs in Audit. `deploy/tools.toml` pins the kyverno CLI 1.20.0 and chainsaw 0.2.15.
- Offline evaluation exists but is buried. `deploy/platform/validate.sh` calls
  `lint/ci-policies/run_cluster_policies.py` after rendering every base and overlay, so the only way to
  check a policy change is the whole `platform-validate` step. `mise.toml` has no `[tasks]`.
- Products render `baukit-app` from a baukit checkout (`BAUKIT_ROOT`) with their `deploy/values.yaml`.
  No product runs Kyverno against its own values.
- Compliance building blocks present: owner-scoped SQL rules, `baukit-erasure`, `baukit-data-subject`,
  consent gating in `@baukit/analytics-core`, cosign-signed images, PSA `restricted`, a Postgres restore
  test with a staleness alert, `docs/threat-model.md`. Absent: SBOM, VEX, `security.txt` and a CVD
  policy, build provenance, a tamper-evident audit log, Global Privacy Control, iOS privacy manifests,
  a control catalog.

## TV: TLA+ trace validation

### How the bridge works

A model says what the protocol may do. Trace validation checks that one run of the real code is one of
those behaviors. The code writes one NDJSON line per protocol step: the event name, its arguments and
the part of the state it can observe. A small trace spec per model reads that file and, at each line,
requires the matching model action to fire with the logged values. Variables the log omits stay
nondeterministic, so TLC searches for any model state that fits. If no behavior matches the whole file,
TLC reports the first line it could not explain. That line is either a code bug or a place where the
model no longer describes the code. Either one is a finding.

This is the technique from Cirstea, Kuppe, Loillier and Merz (2024), used on etcd raft and on Microsoft
CCF. Their experience gives three rules this plan follows. Log state, not only event names: the paper's
2PC case went from 91 states to a timeout when the log carried events alone. Log at the point where the
effect becomes visible, usually the transaction commit. Expect the trace spec to cost more than the
logging. CCF spent about a day on logging and two engineer-months on the trace spec, so start with the
smallest model.

Baukit has an advantage CCF lacked. The paired state-machine tests already drive the real Postgres
stores with the model's actions and fixed seeds. They become the trace producers, so there is no new
scenario driver to write.

### Tasks

| ID | Task | Files | Done when |
|---|---|---|---|
| TV-0 | Toolchain, per D7. tla2tools stays on the stable 1.7.4 pin; no CommunityModules and no third-party example is fetched at check time. A self-written `models/smoke/Counter` spec with one accepted and one rejected trace is the smoke test. When 1.8.0 ships as an immutable release, pin it, add `-noGenerateSpecTE` to `models/check.sh`, and consider `ndJsonDeserialize`. | `deploy/tools.toml`, `models/smoke/`, `models/README.md` | the Counter traces give their expected verdicts; `make models` unchanged |
| TV-1 | Trace event schema v1, one JSON object per line: `{"v":1,"model":"JobLease","seq":n,"clock":c,"node":"w1/s2","event":"Claim","args":{...},"state":{...}}`. `clock` is a Lamport clock; cross-process tests add `vc` (vector clock); under D7 the converter, not the CommunityModules `VectorClocks` module, orders merged lines by it. Commit vectors that both emitters must reproduce byte for byte. | `fixtures/trace/schema-v1.json`, `fixtures/trace/generated-v1.json`, `scripts/vector-generators.toml` | `make vectors-check` covers the trace vectors |
| TV-2 | Rust emitter. New crate `baukit-trace` with a `TraceSink` port, an NDJSON file adapter and a no-op adapter, chosen by an enum (`SelectedTraceSink`) per the dispatch rules. A `trace_event!` macro compiles to nothing unless the crate feature `trace-validation` is on, so production builds carry no cost. The test sets `BAUKIT_TRACE_DIR`; the sink writes `<dir>/<model>/<test>-<seed>.ndjson`. | `rust/crates/baukit-trace/` | unit tests against the TV-1 vectors; `cargo tree -e features` shows the feature off in the generated backend |
| TV-3 | Shared TLA+ module `models/lib/BaukitTrace.tla`, written after the technique of the tracevalidation paper (reference only). `scripts/trace_to_tla.py` turns each NDJSON trace into a generated `TraceData` module. The library keeps a line cursor `l`, defines `IsEvent(e)`, `Silent(A)`, `Logged(r, k, v)`, the inverted acceptance invariant `TraceIncomplete` and the `TraceProgress` cursor report, and checks every line against the spec's per-event `Schema` of `args` and `state` keys. Each model gets `<Name>Trace.tla` (extends the model, instantiates the library, maps each event to its action, `ASSUME TraceSchemaValid`) and `<Name>Trace.cfg` (`INVARIANT TraceIncomplete`, `CONSTRAINT TraceProgress`, `CHECK_DEADLOCK FALSE`). | `models/lib/`, `models/<Name>/`, `scripts/trace_to_tla.py` | JobLease trace spec accepts hand-written traces, rejects a completion by a stale attempt, and reports an unknown or missing key as invalid |
| TV-4 | Runner. `models/trace-check.sh` converts each trace, runs one TLC per file with `-workers 1` and its own `java.io.tmpdir`, files in parallel through `xargs -P`, with a per-file time budget. TLC reporting the `TraceIncomplete` violation means accepted; no error means rejected, and the last cursor report names the first unmatched line. Naming: `traces/*.ndjson` must be accepted, `*_rejected_at_<N>.ndjson` rejected at line N, `*_invalid_at_<N>.ndjson` invalid at line N. | `models/trace-check.sh`, `models/README.md` | the golden accepted, rejected and invalid traces give the expected verdicts |
| TV-5 | JobLease end to end. Add `trace_event!` at the commit of claim, complete, fail, cancel, expire and sweep in `baukit-jobs` store code, plus the lease state each event can see (status, attempt, locked_by, locked_until). P-10 runs with the feature on and writes its eight seeds. | `rust/crates/baukit-jobs/src/store/`, `tests/postgres_state_machine.rs`, `models/JobLease/` | all eight seeds validate; reverting the F-05 fix makes a trace rejected |
| TV-6 | Gate step `model-traces`. It runs the paired tests with `--features trace-validation -- --include-ignored`, then `trace-check.sh` on the fresh traces and the golden ones. `scripts/ci-gate.toml` maps it to the same paths as `models`. Budget under 5 minutes. | `scripts/ci-gate.sh`, `scripts/ci-gate.toml`, `.github/workflows/ci.yml`, `Makefile` (`make model-traces`) | step green locally and in CI; `--plan` selects it for a `baukit-jobs` change |
| TV-7 | Remaining Rust models in order of test readiness: SyncPull (P-11), ErasureSaga (P-14), MembershipCache (P-15), BffSessionFamily (C-07), SuiteLink and SuiteInbox. Each needs its trace spec, emission points and seeds. ErasureSaga and SuiteInbox span processes, so they use vector clocks and `CausalOrder`. | per model | each model's README maps every event to an action and names the emission point |
| TV-8 | TypeScript emitter `@baukit/trace-validation` (dev dependency only) with the same schema, checked against the TV-1 vectors. First user: ClientAccountSwitch (M-07) through its vitest state-machine test (C-02). | `typescript/packages/trace-validation/` | C-02 traces validate in `model-traces` |
| TV-9 | Drift rule in `baukit check`: a model with a `<Name>Trace.tla` must have a test that writes traces for it, and every event name in the trace spec must appear in a `trace_event!` call. A renamed event in code then fails the check before TLC runs. | `cli/src/check/models.rs` | `cli/tests/check_models.rs` covers the missing test and the orphan event |
| TV-10 | Reverse direction, optional. `tlc -simulate` writes random model behaviors; a Rust driver replays them against the real store and compares state after each step. This finds code paths the random test never picks. Use quint-connect's `switch!` driver design as the reference, not as a dependency. Do not adopt `tla-connect` (0.0.4, five stars). | `rust/crates/baukit-jobs/tests/` | one model replays 1,000 simulated behaviors |

### Local end-to-end proof

The tasks above validate traces from one test process talking to Postgres. That proves the store code
matches the model. It does not prove the deployed system does, where an API process enqueues, several
worker processes race for leases, a container dies mid-job and a suite peer delivers events. The second
level runs the existing e2e suites with a trace-enabled build and validates what every process wrote.
All of it runs on the workstation with Docker and the pinned TLC jar, and the gate runs it like any other
step. Nothing needs a hosted service.

Existing suites to reuse:

- Product e2e suites (`e2e/docker-compose.e2e.yml` plus Playwright in `eigenruhe`, `tiefgang`,
  `lesezeichen` and others): api, worker, migrate, Postgres, Redis, Keycloak and the web app. `eigenruhe`
  and `tiefgang` also run a suite peer. These exercise JobLease, SyncPull, BffSessionFamily, SuiteLink,
  SuiteInbox, ErasureSaga (account deletion flows) and ClientAccountSwitch (in the browser).
- Baukit's `make platform-fixture-gate` and `make mcp-fixture-gate`, which boot generated backends with
  web clients, real Keycloak and the daily worker purge.
- `make platform-e2e` suites `postgres-failover`, `node-drain` and `api-disruption`. Today they run
  against an nginx echo, not a baukit backend.

| ID | Task | Done when |
|---|---|---|
| TV-E1 | Trace-enabled images. The backend Dockerfile takes a build argument that turns on `trace-validation`. The e2e compose file builds api and worker with it and mounts a shared `traces` volume at `BAUKIT_TRACE_DIR`. Release images never carry it: the process refuses to start with the feature on when `deployment.environment.name` is `staging` or `production`, and `baukit check` fails a release Dockerfile that sets the argument. | e2e images write traces; a production-environment start with the feature fails |
| TV-E2 | Ordering across processes. Events that commit in Postgres take their sequence number from `nextval('baukit_trace_seq')` inside the same statement that holds the row lock, so conflicting events are ordered the way Postgres serialized them. Events outside the database (browser, suite delivery over HTTP) carry a Lamport clock in a `tracestate` entry and in the job row's `trace_context` (OB-1), and the receiver advances its clock. Each line records both. | a two-worker test produces a merged trace TLC accepts |
| TV-E3 | Merge and split. `baukit models trace --collect <dir>` merges every process's file, orders by sequence and clock, and splits by model and entity (one file per job id for JobLease, per account for ErasureSaga, per device pair for ClientAccountSwitch). Short files keep TLC fast; etcd reports non-linear slowdown past about 3000 events per file. | a full e2e run validates in under 2 minutes |
| TV-E4 | Product e2e hook. Playwright `global-teardown.ts` calls `baukit models trace --collect` after the suite. A failed trace fails the e2e run and prints the first unmatched line with its model action. | one product e2e run validates JobLease, BffSessionFamily and SyncPull traces |
| TV-E5 | Fault scenarios. Add e2e cases that create the interleavings the models care about: `docker compose kill worker` while a job holds a lease (expiry and sweep), two workers on one queue, Postgres restart mid-sync, a suite peer that goes away during delivery, account deletion while a second device syncs. | each scenario's trace validates, and each `_current.cfg` bug, reverted into the code, is caught by its scenario |
| TV-E6 | Baukit-side e2e. `platform-fixture-gate` runs its generated backends with the trace build and validates after the run. `platform-e2e` gets a generated fixture backend in place of the echo for `postgres-failover` and `node-drain`; the traces come out of the pods through a PVC, after which the cluster is deleted as today. This proves the protocols across a real CNPG failover. | `platform-e2e` validates JobLease and SyncPull traces across a failover |

### Products

Products get validated traces for the baukit crates they use (jobs, sync, erasure, suite) without doing
anything, because baukit's gate already checks those protocols. Product work is only for protocols the
product adds itself.

1. `baukit new` and `baukit upgrade` create `models/README.md` with the naming convention and the
   empty mapping table. The TLA+ library `BaukitTrace.tla` is not copied. The CLI embeds it, like the
   templates.
2. New subcommands `baukit models check` and `baukit models trace` replace copies of `check.sh` and
   `trace-check.sh`. They install the pinned jars by sha256 into `.tools/`, using the `deploy/tools.toml`
   schema, so a baukit bump also bumps TLC.
3. The product gate gets a `models` step that does nothing until `models/` holds a model. The product's
   e2e step validates traces after every run (TV-E4), which covers the baukit protocols from day one.
4. Each product lists candidate protocols in its threat model: any flow that spans transactions,
   processes or devices and retries. Typical ones are purchase reconciliation with RevenueCat, webhook
   handling with retries, multi-device sync conflict rules and suite delivery handlers.
5. A new agent skill `baukit-model` explains how to write a model, its `_current.cfg`, its trace spec and
   its emission points, using JobLease as the worked example.

## OB: operability contract and linter

### Where instrumentation is required

The aim is one debugging path for every incident. Start from an alert or a user report with a request
id, find the trace, follow it through every process and dependency, and read the structured log lines
on each span. These are the places where that path breaks today or can break later.

| Place | Logs | Metrics | Traces | Enforced by |
|---|---|---|---|---|
| HTTP and MCP entry points | one access line per request with `request_id`, `trace_id`, route template, status, latency; one error line per 5xx with the error chain | spec 2.1 and 2.6 | server span `{METHOD} {route}`, `traceparent` extracted | `baukit-http` middleware (exists); OB-6 conformance test proves it per route |
| MCP tools | one line per tool call with tool name and outcome | `mcp_tool_calls_total{tool,outcome}`, `mcp_tool_duration_seconds{tool}` (new) | span per tool call | `baukit-mcp` (OB-2) |
| Use cases (services layer) | none by default, errors are logged once at the boundary | product metrics where the domain needs them | one span per public service method | ast-grep rule OB-L3 |
| Outbound adapters (Postgres, Redis, object storage) | error line with the operation name | `db_*` exists; add `redis_command_duration_seconds{command}` | span per port method, `db.operation.name` attribute | ast-grep rule OB-L2 |
| Outbound HTTP (IdP, providers, push, suite peers) | error line with destination and outcome | spec 2.9 (exists) | client span plus injected `traceparent` | `baukit-egress` (OB-1 adds injection) |
| Job enqueue | none | `worker_jobs_enqueued_total{job_kind}` (new) | the enqueuing span's context stored with the row | `baukit-jobs` (OB-1) |
| Job run and recurring jobs | start and end lines with `job_kind`, `job_id`, attempt, outcome | spec 2.4 (exists) | span `job {kind}` linked to the enqueuing trace | `baukit-jobs` (OB-1) |
| Events, outbox, suite delivery | delivery outcome lines | spec 2.11 (exists) | `traceparent` in the event envelope, consumer span linked | `baukit-events`, `baukit-suite` (OB-1) |
| Spawned tasks | inherited | none | the spawning span carried into the task | ast-grep rule OB-L4 |
| Background loops | heartbeat line on failure | `background_loop_last_success_timestamp_seconds{loop}` | span per iteration | ast-grep rule OB-L5 |
| Sync push and pull | conflict and rejection lines | `sync_pull_rows_total`, `sync_push_mutations_total{outcome}`, `sync_conflicts_total{table}` (new) | span per push and pull | `baukit-sync` (OB-2) |
| Auth and admission decisions | denial lines with reason code, never the token | `auth_decisions_total{outcome,reason}` (new), rate limit metrics (exist) | span attributes `enduser.authenticated` and decision | `baukit-auth` (OB-2) |
| Erasure and data subject requests | step lines with request id and table | `erasure_steps_total{step,outcome}`, `data_subject_requests_total{kind,outcome}` (new) | span per saga step | `baukit-erasure`, `baukit-data-subject` (OB-2); feeds the audit log (CP-4) |
| Credential vault | access lines with record kind, never the value | `credential_vault_operations_total{op,outcome}` (new) | span per operation | `baukit-credential-vault` (OB-2) |
| Startup, config, shutdown | effective config with secrets redacted, listener addresses, drain start and end | `build_info` (exists), `process_start_time_seconds` (exists) | flush on shutdown (exists) | `baukit-runtime` (OB-2) |
| Readiness per dependency | failed check with dependency name | `readiness_check_status{check}` (new) | none | `baukit-ops` (OB-2); `baukit doctor` checks that every manifest dependency has a check |
| Web and mobile clients | unhandled errors, failed API calls with `request_id` from the response | API call outcome per route template, Web Vitals, sync queue depth, offline seconds | `traceparent` on every API call, client span for the call | OB-4, OB-5, ESLint rules OB-L8 and OB-L9 |

### Runtime tasks

These make the right thing automatic. A product that uses the baukit boundary types gets the
instrumentation without writing it.

| ID | Task | Done when |
|---|---|---|
| OB-1 | Trace context across async boundaries. Migration adds `trace_context JSONB` to `job_outbox` (with `traceparent`, `tracestate`, `request_id`); `NewJob` captures the current context; the runner opens `job {kind}` with a span link to it and puts `request_id` back into scope. `baukit-events` envelope gets an optional `traceparent`; `baukit-suite` sets it on delivery and links it on ingest. `baukit-egress` injects `traceparent` with the global propagator. | a conformance test sees one trace id from HTTP request through job run to the outbound call (OB-6) |
| OB-2 | Fill the empty crates: spans and the new metrics in the table above for `baukit-sync`, `-erasure`, `-data-subject`, `-credential-vault`, `-auth`, `-mcp`, `-ops`, `-runtime`. Add each metric to section 2 of the telemetry spec and to `SPEC_METRICS`. | `check-metric-names.py` passes; each crate has a test asserting its metric families exist |
| OB-3 | Debug controls on the operations listener: `PUT /ops/log-level` (reload the `tracing` filter, revert after a TTL), histogram exemplars carrying `trace_id`, and Grafana data links from Loki `trace_id` to traces. The ops listener stays `ClusterIP` and authenticated as today. | an e2e test raises the level for one target and sees it revert |
| OB-4 | `@baukit/telemetry-web` and `@baukit/telemetry-native`. They capture unhandled errors (`error`, `unhandledrejection`, a root React error boundary, `ErrorUtils` on React Native), wire `traceparentProvider` into `api-runtime`, and send OTLP over HTTP to a relay route on the API. The relay sits behind the rate limiter, caps payload size and strips anything outside an attribute allowlist. Nothing is written to device storage. Payloads follow the level split below. | template web and mobile apps report a thrown error that arrives in Loki with `trace_id`; a test proves the default level sends only the allowlisted attributes |
| OB-5 | Wire OB-4 into the web and mobile templates and the generated fixture. | all fixture flavors green |

### What each log level may carry

Logging too much is a liability under GDPR and TDDDG section 25. Every field has a minimum level, and
anything that could carry personal data or details read from the user's device sits at `debug` or
lower. Production runs at `info` for the server and `error` for clients, so those fields never leave
the process unless someone raises the level.

| Level | Server may log | Client may send |
|---|---|---|
| `error`, `warn`, `info` (default) | event name, error type and code, route template, job kind, ids that are not personal (`request_id`, `trace_id`, `job_id`), outcome, durations, counts | error type, component name, route template, app version and build, `trace_id`, `request_id` from the failed response |
| `debug` | error message text, pseudonymous owner id, table and column names, provider status details | error message, stack trace with query strings stripped, last navigation steps as route templates |
| `trace` | nothing beyond `debug`; request and response bodies stay forbidden at every level | none |

Server levels go up per target through `PUT /ops/log-level`, and the change reverts after its TTL
(OB-3). A client only reaches `debug` for a support session the user starts, and that switch also
expires. Email addresses, tokens, cookies, IP addresses, user agents, device identifiers and free text
the user typed are never logged at any level.

### Linter rules

A new `baukit check` rule, `operability`, runs these. The ast-grep rules live in `lint/ast-grep/rules/`
like the existing ones. Every rule gets a failing and a passing case in `cli/tests/check_operability.rs`.
Products run the same rules in their gate.

| ID | Rule | How |
|---|---|---|
| OB-L1 | Log calls use structured fields; no interpolated values in the message (`info!("user {}", id)` fails, `info!(user_id = %id, "...")` passes) | ast-grep on `tracing` macros with format arguments |
| OB-L2 | Every method of an adapter impl in an `*-postgres` or `adapters` module has `#[tracing::instrument(skip_all, err)]` | ast-grep on `impl ... for ...` blocks in adapter paths |
| OB-L3 | Every public method of a service impl has `#[tracing::instrument(skip_all, err)]` and a span name equal to the method | ast-grep on `*-services` crates |
| OB-L4 | `tokio::spawn` and `JoinSet::spawn` arguments end in `.instrument(..)` or `.in_current_span()` | ast-grep |
| OB-L5 | A `loop` that awaits `sleep` or `interval.tick` outside baukit crates must go through `baukit-jobs` recurring jobs or `baukit_runtime::supervised_loop` (new, records the heartbeat metric) | ast-grep |
| OB-L6 | Metric label values are string literals or a `.as_str()` / `.as_label()` call on an enum; metric names outside the spec carry the product prefix and appear in the product allowlist | ast-grep plus the existing metric-name catalog |
| OB-L7 | Field names `email`, `token`, `password`, `authorization`, `cookie`, `secret` never appear in `tracing` macros | ast-grep with the spec section 3 scrub list |
| OB-L8 | TypeScript app code does not call `fetch` directly; it uses the `api-runtime` client that carries `traceparent` | ast-grep, mirrors `rust-raw-http-client` |
| OB-L9 | No `console.*` in app code outside the telemetry packages | `@baukit/eslint-config` `no-console` at error |
| OB-L10 | The domain crate has no `tracing` dependency; errors are logged once, at the HTTP or job boundary | Cargo manifest check in `operability` |
| OB-L11 | Every alert in `deploy/observability*` has a `runbook_url` that resolves to a file, and every product metric in the allowlist is used by a dashboard or alert | extends `check-metric-names.py` |
| OB-L12 | Debug-only fields (`error.message`, `owner_id`, `stack`, `provider_detail` and the rest of the `debug` row above) appear only in `debug!` and `trace!` macros on the server and only in the `debug` payload builder on the client; `ip`, `user_agent` and `device_id` appear nowhere | ast-grep for Rust and TypeScript, field list kept in `lint/log-fields.toml` |
| OB-L13 | Every metric the application emits is used by a dashboard or an alert in the same repository | `observability` rule of `baukit check`, see below |

OB-L13 (user, 2026-12-04) closes the gaps in today's `observability` rule. That rule fails a product
metric that appears on no dashboard, but it ignores alerts, skips the check when `dashboards` is empty,
misses metric names held in constants and exempts Baukit's own metrics.

- A metric counts as used when a dashboard panel or an alert in the repository queries it. A recording
  rule counts only if a dashboard or an alert uses its result.
- Dashboards and alerts live in the application's repository, in the directories `[observability]` names.
  An application that emits metrics without that table, or with no dashboards and no alerts, fails.
- The scanner resolves metric names held in constants. A name it cannot resolve is a finding.
- There is no exemption list. An unused metric gets a panel or an alert, or it is deleted.
- Baukit checks its own metrics against the dashboards and alerts in `deploy/observability`, so products
  do not repeat them. 32 of the 55 metrics in the catalog are unused there today.

Done when the rule has a failing and a passing test for each point, Baukit's own metrics pass it, the
generated fixtures pass it, and every product passes it in the bump wave.

Static rules cannot prove that a span reaches the collector, so the runtime is checked as well.

### Conformance tests

| ID | Helper in `baukit-test` | Asserts |
|---|---|---|
| OB-6 | `assert_trace_continuity` | one trace id across request, job enqueue, job run and egress call, using the in-memory OTel exporter |
| OB-7 | `assert_route_observability` | for every route in the OpenAPI document: span name, `route` label equals the template, `request_id` in the access line, error line with `trace_id` on a forced 5xx |
| OB-8 | `assert_log_hygiene` | every captured JSON line has the spec section 3 fields; no value matches an email, bearer or JWT pattern |
| OB-9 | `assert_job_observability` | every registered job kind emits `worker_job_runs_total` and a `job {kind}` span |
| OB-10 | `assert_dependency_readiness` | stopping each dependency container fails readiness with the named check |

The generated backend calls all five in `tests/conformance.rs`, next to the existing
`health_and_metrics_conform_to_baukit`.

## CP: compliance baseline

### What to aim for

Baukit cannot certify a product. A certificate belongs to an organization and its ISMS. What baukit can
do is make the technical controls default, generate the evidence an auditor asks for, and hand each
product a control matrix that is already mostly filled in. Most frameworks ask for the same dozen
engineering controls, so one control catalog maps to all of them.

The baukit standard targets every framework below (decision D3). The catalog maps each control to all of
them, so a product that wants a certificate starts from a filled matrix and adds only its organizational
part. Each audit still needs an auditor, an ISMS owner and an observation period, which no code replaces.

| Framework | Kind | What baukit adds beyond the shared controls |
|---|---|---|
| GDPR, BDSG, TDDDG section 25 | law | CP-7, CP-8, CP-10, the log level split in OB |
| Cyber Resilience Act | law; reporting since 11 Sep 2026, full from 11 Dec 2027; Expo apps and the backends they need are in scope per Commission guidance of 27 Jul 2026 | CP-3, CP-5, CP-6, support period metadata |
| NIS2 (BSIG sections 30, 32, 38) | law for entities with 50+ staff or EUR 10M+ turnover, passed down by contract otherwise | section 30 measures as defaults, CP-5 timers |
| European Accessibility Act, BFSG | law since 28 Jun 2025 for consumer services | CP-11 |
| EU AI Act, Data Act, DORA (as ICT third party) | law | CP-14, CP-10, CP-19 |
| ISO/IEC 27001:2022, 27017, 27018 | certification | the full catalog; 27018 adds subprocessor disclosure and return of customer data (CP-7, CP-10) |
| ISO/IEC 27701:2025 | certification, transition until Oct 2028 | CP-7 record of processing, CP-8 |
| ISO 22301 | certification | CP-15 |
| ISO/IEC 42001 | certification, AI products | CP-14, AI inventory in CP-7 |
| SOC 2 Type II (all five trust services criteria) | attestation, 3 to 12 month observation | CP-13 continuous evidence |
| BSI C5:2026 | attestation; C5:2020 reportedly not accepted from about June 2027 | CP-16 |
| BSI IT-Grundschutz++ | certification from 2027 | the OSCAL output of CP-1 |
| TISAX (VDA ISA 6) | assessment | CP-17 |
| BSI TR-03161 parts 1 to 3, DiGA criteria | certification for health apps | CP-18 |
| HIPAA Security Rule | law for US health data | CP-19, PHI class in CP-7 |
| PCI DSS 4.0.1 SAQ A | self-assessment, hosted payment only | CP-20 |
| CCPA regulations and other US state laws | law; risk assessments since 1 Jan 2026, ADMT from 1 Jan 2027 | CP-8 (GPC), CP-14 |
| OWASP ASVS 5.0 L2 and L3, MASVS 2 | verification baseline | CP-2 checklist; L3 where TR-03161 needs it |
| SLSA 1.2 Build L3, OpenSSF Scorecard, CIS Kubernetes Benchmark | engineering baselines | CP-6, Scorecard gate step, KY and a kube-bench run in `platform-e2e` |

FedRAMP and EUCS stay out: FedRAMP needs a US federal sponsor and EUCS is stalled in the revision of the
Cybersecurity Act.

### Control catalog

| ID | Task | Done when |
|---|---|---|
| CP-1 | `compliance/controls.toml`: baukit controls `BK-nn`, each with a statement, the frameworks it maps to (every framework in the table above, by clause) and `enforced_by` (gate step, test, policy or template file). Generate an OSCAL component definition from it; BSI Grundschutz++ is OSCAL, so the same file serves there. | `baukit check compliance` fails when an `enforced_by` reference does not exist |
| CP-2 | Generated documents from the catalog: the Article 32 TOM document (technische und organisatorische Massnahmen) that German customers ask for in every DPA, a SOC 2 and ISO 27001 control matrix, and an ASVS 5.0 L2 checklist. Product-specific controls are added in the product's own `compliance/controls.toml`. | `baukit compliance render` writes Markdown and OSCAL JSON; fixture output is snapshot-tested |

### Controls to build, by deadline

| ID | Control | Frameworks | Work |
|---|---|---|---|
| CP-3 | Release SBOM and VEX | CRA (mandatory), ISO 8.8, SOC 2 CC7, BSIG section 30 | CycloneDX for Cargo, pnpm and each image (trivy is already pinned); OpenVEX for accepted advisories, generated from the dated osv and deny ignores; attach both to the image with `cosign attest` |
| CP-4 | Tamper-evident audit log, new crate `baukit-audit` | ISO 8.15, SOC 2 CC6 and CC7, C5, PCI 10, TR-03161 | append-only Postgres table with a per-tenant hash chain; events for login, role change, API token create and revoke, export, erasure, admin actions and config change; a recurring job verifies the chain and alerts on a break; owner-scoped reads; retention per data class |
| CP-5 | Vulnerability disclosure and incident timers | CRA (24h and 72h to ENISA), GDPR Art. 33 (72h), BSIG section 32 (24h, 72h, one month) | `SECURITY.md` and `/.well-known/security.txt` in templates with an `Expires` field that `baukit check` keeps in the future; one incident runbook with the three clocks side by side and the report templates |
| CP-6 | Build provenance | CRA, SLSA, ISO 5.21 | in-toto provenance signed with the existing cosign key on release; an `ImageValidatingPolicy` attestation check (KY-S9) |
| CP-7 | Data inventory | GDPR Art. 30, ISO 27701, app stores | `data-inventory.toml` classifies every column of every migration table (`baukit check` parses the migrations and fails on an unclassified column); from it generate the record of processing activities, iOS `PrivacyInfo.xcprivacy`, Play Data Safety answers and the subprocessor list from egress destinations; a test asserts every personal column is covered by erasure and export |
| CP-8 | Consent record and Global Privacy Control | TDDDG section 25, GDPR Art. 7, CCPA, state laws | server-side consent store with purpose, policy version and timestamp; `analytics-core` honours `Sec-GPC` and `navigator.globalPrivacyControl`; the exemption list is configuration, because the Digital Omnibus may move cookie consent into GDPR Art. 88a |
| CP-9 | Restore drill evidence | GDPR Art. 32(1)(c), ISO 8.13, SOC 2 A1, ISO 22301 | the platform restore test writes a signed result record per run; `baukit evidence` collects it |
| CP-10 | Data portability and switching | GDPR Art. 20, Data Act (switching charges banned from 12 Jan 2027), DORA exit | tenant export in a documented JSON format through `baukit-data-subject`, with a format version |
| CP-11 | Accessibility evidence | EAA and BFSG (since 28 Jun 2025), EN 301 549 | axe checks in the web template's Playwright suite, React Native accessibility lint, accessibility statement template |
| CP-12 | Mobile store requirements | Apple 5.1.1(v), privacy manifests, Play deletion link | in-app and web account deletion wired to erasure; privacy manifest from CP-7 |
| CP-13 | Evidence bundle | SOC 2 Type II, ISO 27001 audits | `baukit evidence --release vX` collects SBOM, VEX, provenance, gate summary, policy reports, restore drill records and the control matrix into one signed archive per release |
| CP-14 | AI transparency, only for products with AI features | AI Act Art. 50 (grace ends 2 Dec 2026), ISO 42001, CCPA ADMT (1 Jan 2027) | disclosure component, content provenance metadata, AI interaction log through `baukit-audit` |
| CP-15 | Business continuity | ISO 22301, SOC 2 A1, C5 BCM, BSIG section 30 | RTO and RPO per product in `baukit.toml`; the restore drill (CP-9) and `postgres-failover` e2e prove them and write evidence; DR runbook template |
| CP-16 | C5:2026 customer criteria | C5 | the criteria C5 assigns to the cloud customer, answered once in `docs/compliance/c5-customer-criteria.md`; post-quantum readiness noted per crypto use in the catalog |
| CP-17 | TISAX prototype protection | VDA ISA | data class `confidential-prototype` in CP-7 with stricter access logging through `baukit-audit`; the rest of TISAX maps to ISO 27001 |
| CP-18 | TR-03161 for health apps | TR-03161, DiGAV | MASVS L2 checks in the mobile template (no sensitive data in logs or backups, secure store only, TLS without user trust anchors), EU-only egress enforced by the egress allowlist, version-tied release evidence since the certificate binds a version |
| CP-19 | Contract templates | DORA Art. 28 to 30, HIPAA BAA, GDPR Art. 28 | DPA with TOM annex from CP-2, DORA exit and audit-rights annex, BAA template; stored as templates, signed per customer |
| CP-20 | Payment page integrity | PCI DSS SAQ A eligibility | strict CSP with SRI from `@baukit/csp` on every page that embeds a payment iframe, a script inventory, CSP violation reports into Loki |

Organizational controls stay with each product owner: ISMS scope, risk register, supplier contracts,
training, access reviews, management approval under BSIG section 38. The templates can hold empty
skeletons for them, but no check can make them true.

### Products

`baukit new` adds `compliance/controls.toml` (product additions only), `data-inventory.toml`,
`SECURITY.md` and `security.txt`. `baukit check compliance` runs in the product gate. A product starts
with every baukit control inherited and only writes rows for what it adds. Rollout follows the deadline
order: CP-3 and CP-5 first, CP-7 and CP-8 next, the rest with the release that ships them.

## KY: Kyverno hardening

All new policies are `policies.kyverno.io/v1` CEL types. Kyverno 1.20 no longer enforces `ClusterPolicy`.
Upstream sources: `kyverno/policies` `main` (Apache-2.0, CEL samples; its audit grades several samples
"partial", so read each before copying), Polaris, kube-score and kube-linter (check lists only). Do not
copy code from `nirmata/kyverno-policies`. It is AGPL-3.0.

Each policy follows the current pattern: Audit everywhere and Deny in tenant namespaces as two policies
with complementary selectors where needed, a `kyverno test` suite with a pass and a fail resource, and an
exception only with a `baukit.dev/reason` annotation, counted in `lint/budget.toml`.

### Security policies

The PSS `restricted` set already covers `runAsNonRoot`, `allowPrivilegeEscalation`, dropped
capabilities, seccomp, host namespaces and host paths, in Audit cluster-wide, with PSA enforcing in
tenants. These are the gaps.

| ID | Policy | Mode | Upstream |
|---|---|---|---|
| KY-S1 | `require-readonly-rootfs`: every container sets `readOnlyRootFilesystem: true` | Deny in tenants | `best-practices-vpol/require-ro-rootfs` |
| KY-S2 | `require-explicit-security-context`: the pod and every container set the PSS fields explicitly, not by PSA defaulting, so a namespace label change cannot loosen them | Deny in tenants | custom |
| KY-S3 | `disallow-secrets-in-env`: no `secretKeyRef` in `env`; secrets come from mounted files | Audit first | `other-vpol/disallow-secrets-from-env-vars` |
| KY-S4 | `require-ingress-tls`: every Ingress host has a TLS entry; no wildcard hosts in tenants | Deny | `other-vpol/require-ingress-https`, `restrict-ingress-wildcard` |
| KY-S5 | `restrict-rbac-escalation`: no `escalate`, `bind` or `impersonate` verbs, no `nodes/proxy`, no `secrets` list or watch outside system namespaces | Deny | `other-vpol/restrict-escalation-verbs-roles`, `restrict-clusterrole-nodesproxy`, `restrict-secret-role-verbs` |
| KY-S6 | `deny-legacy-sa-token-secrets`: no `kubernetes.io/service-account-token` Secrets | Deny | `other-vpol/deny-secret-service-account-token-type` |
| KY-S7 | `block-ephemeral-containers` in production tenants | Deny | `other-vpol/block-ephemeral-containers` |
| KY-S8 | `require-workload-netpol`: every tenant workload is selected by an allow NetworkPolicy besides the generated default deny | Audit in cluster, enforced offline (KL-3) | custom; the upstream validator is graded missing |
| KY-S9 | `verify-baukit-provenance`: extend `verify-baukit-images` to require the CP-6 attestation | Deny | `other-ivpol/verify-image-slsa` |
| KY-S10 | `restrict-privileged-ports`: no containerPort below 1024 in tenants | Deny | kube-linter `privileged-ports` |

### Reliability policies

| ID | Policy | Mode | Upstream |
|---|---|---|---|
| KY-R1 | `require-emptydir-sizelimit`: every `emptyDir` sets `sizeLimit` | Deny in tenants | custom one-liner, `object.spec.?volumes.orValue([]).all(v, !has(v.emptyDir) \|\| has(v.emptyDir.sizeLimit))` |
| KY-R2 | `require-ephemeral-storage`: containers request and limit `ephemeral-storage` | Deny in tenants | `other-vpol/require-emptydir-requests-limits` (fix its `orValue` defect) |
| KY-R3 | `require-memory-limit-equals-request` and no CPU limit, per the resource budgets contract | Audit | `other-vpol/memory-requests-equal-limits`, `forbid-cpu-limits` |
| KY-R4 | `require-pdb-for-replicated`: a replicated Deployment or StatefulSet (`replicas > 1`, or targeted by an HPA with `maxReplicas > 1`) is selected by a PDB; single-replica workloads need none | Audit in cluster, enforced offline (KL-3) | legacy `require-pdb` on `release-1.19`, rewrite with `resource.List` |
| KY-R5 | `require-topology-spread`: replicated workloads set `topologySpreadConstraints` on `kubernetes.io/hostname`, plus zone once there is more than one zone; single-replica workloads are skipped | Deny in tenants | `other-vpol/topologyspreadconstraints-policy` (restore its `failurePolicy: Ignore`) |
| KY-R6 | `validate-pdb`: `minAvailable` below replicas, `maxUnavailable` above zero, `unhealthyPodEvictionPolicy: AlwaysAllow` | Deny | `other-vpol/pdb-maxunavailable`, Polaris `pdbDisruptionsIsZero`, kube-linter `pdb-unhealthy-pod-eviction-policy` |
| KY-R7 | `validate-hpa`: a workload targeted by an HPA leaves `replicas` unset; `minReplicas` may be 1 | Deny in tenants | Polaris `hpaMinAvailability`, kube-score |
| KY-R8 | `require-startup-probe` for containers with a liveness probe, and liveness differs from readiness | Deny in tenants | `other-vpol/ensure-probes-different`; startup part custom |
| KY-R9 | `require-graceful-shutdown`: `terminationGracePeriodSeconds` at least the drain deadline plus a margin, and a `preStop` sleep on pods behind a Service | Deny in tenants | custom |
| KY-R10 | `require-priorityclass` from an allowed list | Audit, Deny in production | `other-vpol/require-pod-priorityclassname` |
| KY-R11 | `validate-rollout`: `revisionHistoryLimit` at most 5; `maxUnavailable` not 100%; selector labels match the template | Deny | kube-linter `no-rolling-update-strategy`, kube-score selector check |
| KY-R12 | `validate-jobs`: Jobs set `ttlSecondsAfterFinished` and `backoffLimit`; CronJobs set `concurrencyPolicy` and `startingDeadlineSeconds` | Deny in tenants | `other-mpol/add-ttl-jobs` as reference |
| KY-R13 | `prevent-bare-pods` in tenants | Deny | `other-vpol/prevent-bare-pods` |
| KY-R14 | `require-pod-antiaffinity` for replicated StatefulSets (Postgres and Redis pods outside CNPG) | Audit | kube-score `deployment-has-host-podantiaffinity` |
One replica is always allowed (D4). Local and dev environments run every workload with one replica, and
no policy asks for more. A workload counts as replicated when `replicas > 1`, or when an HPA targets it
with `maxReplicas > 1`. Only replicated workloads fall under KY-R4 (PDB), KY-R5 (topology spread) and
KY-R14 (anti-affinity). Hostname spread uses `whenUnsatisfiable: ScheduleAnyway` on the single-node k3d
platform and `DoNotSchedule` in overlays with three or more nodes.

### Cross-resource rules and apply order

KY-R4 and KY-S8 look at a second object. In the cluster they use `resource.List` in a CEL variable with
background scanning off, and they stay in Audit. A Deny there fails whenever Flux applies the workload
before its PDB or NetworkPolicy. They are enforced where the whole bundle is visible: offline, over the
complete render (KL-3). Kyverno PR 15846 gave the CLI an in-memory client built from all `--resource`
objects. It was written for the legacy `apiCall` path. KY-0 proves whether CEL `resource.List` sees
sibling objects in 1.20 before KL-3 relies on it.

### Tasks

| ID | Task | Done when |
|---|---|---|
| KY-0 | Spike: does `kyverno apply` resolve CEL `resource.List` against sibling resources from the same render? If not, KL-3 checks the pairs with a small Python checker over the rendered bundle, as the `dangling-*` checks in kube-linter do. | a test proves one behavior or the other |
| KY-1 | Fix `baukit-app` first so the chart passes every new policy with default and all-options values: `readOnlyRootFilesystem`, `emptyDir.sizeLimit`, ephemeral storage, startup probes, `preStop` and PDB eviction policy. The default stays `replicas: 1`. When a workload is replicated, the chart always renders its PDB and topology spread; today `topologySpread.enabled: false` can drop the spread for a replicated workload. | `helm template` passes KL-2 with every values profile, including one with `replicas: 1` and one with `replicas: 3` |
| KY-2 | Add the security policies KY-S1 to KY-S10 with tests | `make policies` green |
| KY-3 | Add the reliability policies KY-R1 to KY-R14 with tests | `make policies` green |
| KY-4 | Platform components: run each new policy in Audit against the rendered platform bases, read the PolicyReports in k3d, and fix the base or add a reasoned exception. The exception budget may not grow without a reason that names the invariant. Known from KY-3: `validate-pdb-platform` (Audit) reports the four Kyverno controller PDBs, Traefik's and the CNPG pooler `postgres/postgres-cluster-pooler-rw` for a missing `unhealthyPodEvictionPolicy: AlwaysAllow`; once they pass, merge it into `validate-pdb` as a cluster-wide Deny. | `make platform-e2e` green; budget diff reviewed |
| KY-5 | Chainsaw e2e for admission Deny of the new tenant policies on k3d, including the generated defaults | chainsaw suite in `platform-e2e` |
| KY-6 | Switch Audit to Deny for the policies marked Deny once the platform and every product render pass | all 13 products pass `baukit policy check` |

## KL: Kyverno locally, before anything deploys

### Tasks

| ID | Task | Done when |
|---|---|---|
| KL-1 | `scripts/kyverno-policies.sh` with three modes. `test` runs `kyverno test` on `deploy/platform/kyverno-policies/tests/` and `deploy/platform/lint/ci-policies/tests/` with `--require-tests` and `--detailed-results`. `apply` renders `baukit-app` with every values profile and applies the cluster policy set plus the PSS chart policies. `all` runs both. It uses `baukit_use_tools` for the kyverno and helm pins in `deploy/tools.toml`, so there is one pin and no second copy in mise. | `sh scripts/kyverno-policies.sh all` finishes in under 60 s on a warm `.tools/` |
| KL-2 | Make and mise entries. `make policies` (all), `make policies-test` (test only). `mise.toml` gets `[tasks.policies]` running `sh scripts/kyverno-policies.sh all` and `[tasks."policies:test"]`, so `mise run policies` works without make. | both entry points run the same script |
| KL-3 | Bundle checks over a full render: the cross-resource rules (PDB for replicated workloads, NetworkPolicy per workload, Service and HPA selectors that match a workload) run in Deny over the whole rendered bundle, using the KY-0 result | a render with a replicated Deployment and no PDB fails locally |
| KL-4 | Gate step `kyverno-policies`, its own lane in `scripts/ci-gate.toml`, mapped to `deploy/platform/kyverno-policies/**`, `deploy/platform/lint/ci-policies/**` and `deploy/chart/**`, and a CI job that calls `scripts/ci-gate.sh --step kyverno-policies`. `validate.sh` calls the same script for its policy part instead of keeping its own copy. | `--plan` selects only this step for a policy-only change; `platform-validate` still covers renders of the platform bases |
| KL-5 | `baukit policy check` for products. The CLI embeds the policy set, like it embeds templates. It renders `baukit-app` from `BAUKIT_ROOT` with the product's `deploy/values.yaml` and each overlay under `deploy/gitops/`, then runs `kyverno apply` and the KL-3 bundle checks. The product gate and `baukit check` call it. | every product gate runs it; a product values change that removes the PDB fails locally |
| KL-6 | Policy reports as evidence: `--policy-report` output in JSON lands in `.ci-gate/` and in the CP-13 evidence bundle | the evidence archive contains a policy report per release |

Expected `skip` results do not fail in the Kyverno CLI, as the existing README notes. KL-1 therefore
counts pass and fail rows per suite and fails when a suite has no fail row.

## PV: product verification for critical code

baukit proves its own risky kernels. It has 31 Kani harnesses (K-01 to K-24), three Verus twins (V-01 to
V-03) pinned to production by `rust/verus/equivalence`, 19 fuzz targets with per-target budgets, eight
TLA+ models and the P-xx state-machine proptests. ADR 0027 assigns one tool per property class. Products
get little of this: the strict profile's fuzz lane with one `item_body` target, one proptest example
(`router_proptest.rs`), and a how-to in `docs/guide/security.md` that only describes baukit's own
proofs. No template has a Kani harness, a Kani or Verus pin, or a proof step, and no skill tells an agent
which product code deserves any of it. ADR 0027 also admits that nothing checks whether a new kernel gets
the tool its class calls for.

The goal is that each product proves the few functions where a bug is silent and expensive, and nothing
else. Proofs on CRUD handlers or glue code cost gate minutes and maintenance and catch nothing a unit test
wouldn't. Most product candidates will end in proptest or fuzz. Kani covers arithmetic and panic freedom,
and Verus stays rare.

### Selection procedure

The skill makes an agent apply these steps in order.

1. List candidates of these kinds only: money and quota arithmetic, authorization and tenant-isolation
   decisions, state machines and idempotency keys, parsers of untrusted bytes, token and signature
   handling, ordering across processes, and erasure completeness.
2. Keep a candidate only if a wrong answer is silent and costly: lost money, a cross-tenant read, a
   double apply, a panic an attacker can trigger, data that survives erasure. If an ordinary test would
   catch the same bug loudly, drop it.
3. Extract a pure kernel: plain inputs, no clock read, no I/O, no lock, as ADR 0027 requires. If that
   isn't possible, the job is a refactor first.
4. Pick the cheapest tool that gives real assurance.

| Code | Tool |
|---|---|
| Rules, quotas, idempotency, state transitions | proptest on the kernel against an oracle or a round trip, with edge-biased strategies like the equivalence crate's |
| Parsers of untrusted bytes, token decoding | cargo-fuzz target with a line in `budgets.txt` |
| Integer arithmetic on money or quotas, panic freedom within bounds | Kani harness with a `Bounds:` line |
| Small loop-free kernel that must hold over traces of any length | Verus twin plus an equivalence crate, last resort |
| Protocol across transactions, processes or devices | TLA+ model and trace validation, via the TV products work and the `baukit-model` skill |
| Tenant isolation in SQL | none of these; the second-principal denial test from the agent rules already covers it |

Not on the list: CRUD handlers, DTO mapping, adapters, config loading, UI components, and anything that
only calls a baukit kernel. Products inherit the proofs of `baukit-ratelimit`, `-sync`, `-auth`, `-jobs`
and `-egress`. A product proof that wraps one of those is waste.

### Budget and headers

- Per product at most 8 Kani harnesses, 2 Verus twins, 6 fuzz targets and 2 TLA+ models. The caps live
  in baukit's check defaults. A product cannot raise them in its own config; a higher cap is a baukit
  change with a reason that names the threat.
- The product's proof lane stays under 5 minutes on a pull request: 60 s per Kani harness, 20 to 30 s per
  fuzz target. Longer runs go to a nightly job. For scale, baukit's own kani step takes 565 s for 31
  harnesses.
- Every harness, twin, fuzz target and property test that claims a P-, K-, V- or F- id carries a doc
  header with the id, the invariant in one sentence, `Guards: crate::path::fn`, `Bounds:` where it
  applies, and at least one `Mutant:` line. The threat-model row names that id, and the
  `baukit-threat-model` skill gets a "proved by" column.

### Keeping proofs honest

A proof that no longer touches production code, or that passes whatever the code does, is worse than none
because it looks like assurance.

- `Guards:` must resolve to an existing function, and a Kani harness must call that function, not a copy.
- Each Verus twin needs an equivalence test against production, as `rust/verus/equivalence` does.
- Declared mutants. Each `Mutant:` line names a file and one textual change, for example
  `saturating_sub -> wrapping_sub`. A runner applies each mutant in a scratch copy, reruns only that
  proof, and fails if the proof still passes. Declared mutants are cheaper and more deterministic than
  mutating everything, and they show the proof bites. baukit has no mutation check today; the only
  "perturb it once" step is a manual line in `baukit-mirrored-domain-logic`.
- Vacuity guard: every Kani harness has a `kani::cover!` that must be reached, so an `assume` cannot rule
  out every input.

### Tasks

| ID | Task | Done when |
|---|---|---|
| PV-0 | Update ADR 0027: products follow the same tool-per-class rule within the PV caps; fix the stale 60 s fuzz budget (budgets.txt says 30 s, 20 s for targets that plateau) | ADR merged; `docs/verification.md` links it |
| PV-1 | Extend `scripts/list-proofs.py` to parse `Guards:` and `Mutant:` and dogfood both on every baukit K-, V- and P- id | `list-proofs.py --check` fails on a baukit harness without `Guards:` or `Mutant:` |
| PV-2 | Declared-mutant runner `scripts/proof-mutants.py` for baukit: applies each `Mutant:` in a scratch copy, runs the one proof (kani harness, proptest, equivalence test), fails when a mutant survives; `kani::cover!` in every harness. Nightly step `proof-mutants`, and on PRs that touch a guarded file through `--affected` | every K- and V- id has a mutant that the runner kills, and a deliberately weakened harness fails the step |
| PV-3 | Agent skill `baukit-critical-proofs` in the style of `baukit-security-testing`: when to use, the selection procedure and tool table, extract the kernel, write the property with its header, prove it bites, register in the gate, verify, do not. It links `baukit-threat-model`, `baukit-security-testing` and `baukit-model`. Row in `docs/guide/agent-skills.md`; `docs/guide/security.md` gets a product how-to with a worked Kani and proptest example | an agent run of the skill on one product picks candidates that match the procedure, and the skill passes the agent-docs check |
| PV-4 | `baukit check` rule `proofs` for baukit and products: headers present, `Guards:` resolves to a `fn` (syn walk), the harness body calls it, caps respected, each twin has an equivalence test, a proof lane exists when a `#[kani::proof]` exists. It does not run provers | a fixture with a stale `Guards:`, a harness that calls a copy, and a ninth harness each fail the rule |
| PV-5 | Template scaffold in the strict profile: a `kani` lane in `quality-gate.sh` that does nothing until a `cfg(kani)` exists, installs the pinned kani-verifier into `.tools/` on first use (not in the default `mise install`), and takes the `cargo kani setup` flock like baukit's gate; one example harness on a template kernel with `Guards:`, `Bounds:` and `Mutant:`; `proof-mutants` as a product step; a nightly workflow template with longer fuzz and full Kani budgets | the generated fixture is green in every flavor with the example harness, and `baukit upgrade` adds the files to an existing product |
| PV-6 | Verus for products stays documentation only: the skill explains the twin and equivalence layout and points at `rust/verus`. No scaffold until a product has a kernel that needs it | skill section reviewed |
| PV-7 | Product rollout: in the bump wave each product runs the skill once, records its candidates and verdicts in `docs/threat-model.md` (including "none, because ..."), and writes the proofs it keeps within the caps. Most should end in proptest and fuzz | every product's threat model has the verification section, and its gate passes `baukit check proofs` and the proof lane |

PV-1 and PV-2 are baukit-only and small, so they can move into an earlier release if a wave has room.
PV-3 to PV-5 ship together, because the skill refers to the check rule and the scaffold.

## Rollout to products

Every workstream reaches products the same way, through a baukit release and the product's next bump.

1. The release carries the new `baukit check` rules, CLI subcommands (`models`, `policy check`,
   `compliance render`, `evidence`) and template files.
2. `baukit upgrade` adds the new template files: `models/README.md`, `compliance/controls.toml`,
   `data-inventory.toml`, `SECURITY.md`, `security.txt`, conformance test calls, the telemetry packages
   in web and mobile.
3. The product gate picks up the new steps through the template's `scripts/ci-gate.sh`.
4. Violations get fixed in the bump wave, not suppressed. There are no baselines and no budget raises,
   in line with the existing no-linter-workaround rule. The order that keeps waves small is KL and KY,
   then OB linter rules, then CP-7 (data inventory), because CP-7 touches every table.
5. Bump waves use at most three agents at a time and run Docker tests only under the heavy-run slots.

## Sequencing

| Release | Contents |
|---|---|
| 0.35.0 | KL-1 to KL-4, KY-0, KY-1, TV-0 to TV-4, OB-1, CP-3, CP-5 |
| 0.36.0 | KY-2, KY-3, KL-3, KL-5, TV-5, TV-6, TV-E1 to TV-E3, OB-2, OB-L1 to OB-L7, OB-6 to OB-10, CP-1, CP-6 |
| 0.37.0 | OB-3 to OB-5, OB-L8 to OB-L12, TV-7, TV-9, TV-E4, TV-E5, CP-2, CP-4, CP-7, CP-8, CP-15 |
| 0.38.0 | KY-4 to KY-6, TV-8, TV-E6, CP-9 to CP-13, CP-16 to CP-20, product `models` and `compliance` scaffolds, SEC-1 to SEC-3 |
| 0.39.0 | PV-0 to PV-6, OB-L13, then PV-7 in the bump wave |
| 0.40.0 | Gateway API plan, Phases 1 to 3, then Phase 4 in the repositories that consume baukit |
| after 0.40.0 | Gateway API plan, Phase 5 |
| 0.41.0 | TypeScript quality plan, all of it, then one bump per product |
| later | TV-10, CP-14, product-specific models, Verus scaffold for products if one needs it |

Each release goes through the full gate, the generated-fixture gate in all flavors, and the product bump
wave before the next release starts.

## Decisions

Decided on 2026-11-30.

| ID | Decision |
|---|---|
| D1 | tla2tools 1.8.0 is allowed as a dated exception to the newest-stable pin rule, pinned by sha256 and replaced by the 1.8.0 release once it ships (TV-0). |
| D2 | Log as little as possible. Anything that could raise TDDDG section 25 or GDPR questions (message text, stacks, pseudonymous ids) moves to `debug`, which production does not run by default. See the level table in OB and lint rule OB-L12. |
| D3 | The baukit standard targets all frameworks in the CP table. |
| D4 | One replica is always allowed, and local and dev run with one. A workload with `replicas > 1`, or an HPA with `maxReplicas > 1`, must have a PDB and topology spread (KY-R4, KY-R5). |
| D5 | `baukit-trace` and `baukit-audit` are new crates. Both are opt-in units under ADR 0007, and `baukit-trace` stays out of production dependency trees. |
| D6 | No third-party code or binaries are copied into baukit or hosted by us (2026-11-30). tla2tools 1.8.0 is pinned only if upstream offers an immutable artifact; otherwise TV-0 stays on 1.7.4 without the depth-first queue until 1.8.0 ships. The EWD998 smoke files are downloaded at a pinned commit and checked by sha256, not vendored. `BaukitTrace.tla` is written in our own words. |
| D7 | Trace validation runs on the stable tla2tools 1.7.4 (2026-11-30). Upstream has no immutable 1.8.0 artifact: its CI re-uploads the GitHub v1.8.0 asset on every master build, and Maven Central only has a thin snapshot. `models/trace-check.sh` turns each NDJSON trace into a generated TLA+ module with our own converter, so no CommunityModules, no `POSTCONDITION`, and no third-party example downloaded at check time. A move to `ndJsonDeserialize` waits for the 1.8.0 release. |

## Progress

Claude orchestrates this plan. Implementers are Opus 5.5 subagents at effort low, at most eight at once,
each in its own worktree (`baukit-worktrees/as-<name>`, branch `task/as-<name>`) cut from the
integration branch `task/assurance` (worktree `baukit-worktrees/as-int`). No handback is merged before
the orchestrator has read the diff, rerun the acceptance check and looked for shortcuts. Briefs and
reports live in `~/.cache/baukit-orchestrator/assurance/`.

Legend: `[ ]` open, `[~]` in progress (agent named), `[x]` merged into `task/assurance` and verified.

### 0.35.0

- [x] KL-1 `scripts/kyverno-policies.sh` test, apply, all
- [x] KL-2 `make policies`, `make policies-test`, mise tasks
- [x] KL-4 gate step `kyverno-policies`, CI job, `validate.sh` reuses the script
- [x] KY-0 spike: CEL `resource.List` over sibling resources in `kyverno apply`
- [x] KY-1 `baukit-app` chart passes the new policies with every values profile
- [x] TV-0 tla2tools 1.7.4 per D7, self-written smoke test
- [x] TV-1 trace event schema v1 and vectors
- [x] TV-2 crate `baukit-trace`
- [x] TV-3 `models/lib/BaukitTrace.tla`, JobLease trace spec
- [x] TV-4 `models/trace-check.sh`
- [x] OB-1 trace context across jobs, events, suite and egress
- [x] CP-3 release SBOM and VEX
- [x] CP-5 `SECURITY.md`, `security.txt`, incident runbook
- [x] release 0.35.0: full gate, PR #49, hosted CI, tag; npm and GitHub release published, crates.io failed
- [x] release 0.35.1: crates.io publish fix (consumer-recipe manifest), full gate, PR #50, tag, publish

### 0.36.0

- [x] KY-2 security policies KY-S1 to KY-S10 (merged; KY-S6 uses the projected Prometheus token, live check in platform-e2e)
- [x] KY-3 reliability policies KY-R1 to KY-R14 (merged 80d072a6; CNPG exceptions raise the budget to 17 with named fields; live check in platform-e2e)
- [x] KL-3 bundle checks over a full render (merged 08d88dac)
- [x] KL-5 `baukit policy check` (merged; `policy` rule in `baukit check`, run by every generated product CI and the strict gate; Deny fails, Audit reports)
- [x] TV-5 JobLease end to end (merged; per-job projection over multi-job P-10, F-05 golden `p10_seed2_stale_complete_rejected_at_50`)
- [x] TV-6 gate step `model-traces` (merged; 51 s on as-int)
- [x] TV-E1 trace-enabled images (merged; `BAUKIT_TRACE_VALIDATION` arg, compose `trace` profile, `trace-build` rule, start refused in staging and production)
- [x] TV-E2 ordering across processes (merged; `nextval(baukit_trace_seq)` in the RETURNING, Lamport clock `baukit=lc:<n>` in tracestate)
- [x] TV-E3 `baukit models trace --collect` (merged; two-worker compose run collected and validated in 111 s)
- [x] OB-2 instrument the empty crates (merged; constructors register zero series once, `supervised_loop`, startup and listener lines in the templates)
- [x] OB-L1 to OB-L7 operability linter rules (merged 04e041aa; `baukit check operability`; OB-L5 points at `supervised_loop` from OB-2)
- [x] OB-6 to OB-10 conformance helpers (merged; generated `tests/conformance.rs`, one access line per request)
- [x] CP-1 control catalog and OSCAL (merged aa31eeb7; frameworks without verified clauses listed in the log)
- [x] CP-6 build provenance (merged aa31eeb7)
- [x] release 0.36.0 (PR #51, merge `ef6c508b`, tag `v0.36.0`; 23 crates and 27 npm packages published 2026-12-01)

### 0.36.1 patch (from `v0.36.0`, for the product wave)

Product bumps to 0.36.0 hit these. Each lands on a branch cut from the tag, is released as 0.36.1,
then merges forward into `task/assurance`.

- [x] OB-L5 flags only loops whose wake sources are all timers; actors and sessions that also await a
  channel, stream or socket pass; load-test and tooling crates are skipped by path (schlauzug, hebkit) (merged 0221492f on task/patch-0.36.1; 75 product findings left, 71 periodic, 4 in vendor that check skips)
- [x] FX-8 and FX-9 policy check layouts (leitbild, heldengang, bauvisite, pruefstand) (released in 0.36.1, 2c66c657)
- [x] `McpConfig::user_requests_per_minute`, a per-principal bucket after the policy (lesezeichen drops
  its vendored baukit-mcp; schlauzug's serde remote mirror must add the field)
- [x] Gate, CI, release 0.36.1, notify platform-infra-8a (PR #53, merge 1d4ada0b, tag v0.36.1, published 2026-12-02)

### 0.37.0

- [x] OB-3 debug controls on the ops listener (merged f117edfc; `PUT /ops/log-level` on API and worker, real-Prometheus exemplar test, platform exemplar storage and Grafana trace links)
- [x] OB-4 `@baukit/telemetry-web`, `@baukit/telemetry-native` (merged b6494d49; relay `POST /telemetry/v1/logs` in baukit-http, unauthenticated inside the IP limiter; the Loki arrival proof waits for platform-e2e; npm trusted publishers needed for `@baukit/telemetry-web` and `-native`)
- [x] OB-5 wire telemetry into templates and fixtures (merged b6494d49; `telemetry.test.tsx` in the web and mobile templates)
- [x] OB-L8 to OB-L12 (merged 45d8b78a; `no-console` at error, metric lint `--runbooks`/`--require-used`, `lint/log-fields.toml` with Rust and TS field rules; integration gate pending)
- [x] TV-7 remaining Rust models (merged 059057b3; SyncPull, MembershipCache, BffSessionFamily, SuiteLink, SuiteInbox, each with a mutation the trace check rejects; no new bug beyond FX-10)
- [x] TV-9 drift rule in `baukit check` (merged 059057b3; model-traces counts in-crate test modules)
- [x] TV-E4 product e2e hook (merged; product e2e hook with trace collect, gated 677ecd24f)
- [x] TV-E5 fault scenarios (merged; nine trace-e2e scenarios incl. suite-peer-leaves and delete-during-sync, gated 677ecd24f)
- [x] CP-2 generated compliance documents (merged 1b8e99c0; `baukit compliance render`, migrations of all 13 products read)
- [x] CP-4 crate `baukit-audit` (merged c4850422 and 7d4d7bba; emitters for erasure, export, login, API tokens and `PUT /ops/log-level`, all keyed by the auth subject; role changes have no baukit code, products emit `RoleChanged`)
- [x] CP-7 data inventory (merged 1b8e99c0; `baukit compliance inventory init`; laufbefund must move the EXECUTE ADD COLUMN loops in 0065 and 0072 out of DO blocks)
- [x] CP-8 consent record and GPC
- [x] CP-15 business continuity (merged ac2925b9; `[continuity] rto`/`rpo` and a check rule, DR runbook template, failover and restore e2e write `continuity/<suite>.json`; existing products must add `[continuity]`)
- [x] FX-1 gate: every cargo step sets `RUSTC_WRAPPER`; `rust-msrv` builds with the global kache wrapper and leaves read-only outputs later sccache steps cannot overwrite (merged dd653774)
- [x] FX-2 template `android-env.sh`: android-boot trusts the gate's emulator reservation instead of host load at boot time (hebkit booted one emulator, schlauzug waited 1500 s) (merged dd653774)
- [x] FX-3 baukit-jobs `process_claimed_job`: one await with an optional request-id scope, and a test that bounds the future's size against the handler's (merged 1f1341c2; scope_request_id returns the scope future too; 67 KB for a 65 KB handler, was 135 KB)
- [x] FX-4 `baukit check template-files`: compare template-owned files against the render, and `--update` refuses to record a hash that differs from it (merged 1f1341c2)
- [x] FX-5 template `osv-scanner.toml`: render RUSTSEC-2026-0543 only for flavors that reach it (merged dd653774; rmcp 3.12.0 fixes RUSTSEC-2026-0543, so the ignore is gone instead; template changelog says `cargo update -p rmcp`)
- [x] FX-6 baukit-test watchdog: bound container create, pull and inspect so a stalled Docker daemon fails fast with a named step (merged 1f1341c2; testcontainers runs create, start and wait in one call, so a stall there reports as create)
- [x] FX-7 newest-stable image bumps: Flux 2.10.1 controllers, Traefik v3.8.0, hcloud-csi-driver v2.24.3, rustfs 1.0.7 (merged dd653774; platform-e2e pending on the integration gate)
- [x] FX-8 `baukit check policy` handles product deploy layouts: an umbrella `deploy/Chart.yaml` with an aliased baukit-app dependency (leitbild), top-level values for sibling charts (heldengang `suite:`, bauvisite `executor:` and `inventory:`), and a gitops overlay that renders no baukit-app HelmRelease (pruefstand deploys through `deploy/k8s`), which gets a note instead of an error
- [x] FX-9 `baukit policy check --resources <file>` evaluates the bundle against a dump of live objects, so platform bumps can preflight live tenants (`kyverno apply --cluster` evaluates zero ValidatingPolicy rules)
- [x] FX-10 baukit-sync paged resync livelock (found by TV-7): `check_pull_cursor` rejects a cursor in (0, horizon), so a full resync's second page fails again whenever an owner has more than one page of rows below the purge horizon; fix in Rust and `sync-client` with a SyncPull progress property (merged 059057b3; ships in 0.37 because `open_pull_window` changes signature and no product uses it)
- [x] FX-11 `baukit check` walk applied the enclosing repo's `.gitignore`, so a product generated under a gitignored
  directory (CI's `.generated-fixture/`) lost files from every rule (merged 93a335e7; ignored-root detection, `parents(false)`,
  subdirectory walks anchored at the product root)
- [x] CP-7b erasure of the entitlement cache: CP-7's inventory read found entitlement rows that identity erasure does not reach
- [x] TV-7b ErasureSaga trace model: needs a multi-process saga test (job, inline attempt, worker, IdP answer, concurrent product write) before a trace spec can accept more than trivial traces
- [x] release 0.37.0

### 0.38.0

- [x] KY-4 platform components under the new policies
- [x] KY-5 chainsaw admission e2e
- [ ] KY-6 Audit to Deny
- [x] TV-8 TypeScript emitter
- [x] TV-E6 baukit-side e2e traces, plus from TV-E5 (user, 2026-12-02): MembershipCache in the platform template (HubAccountPlan read, eviction handler, hub stand-in) and SuiteLink e2e
- [x] CP-9, CP-10, CP-11, CP-13
- [x] CP-12 mobile store requirements
- [x] CP-16, CP-19
- [x] CP-17, CP-18, CP-20
- [ ] web images of Clerk and WorkOS products sign in through the lab Keycloak (platform-infra request, 2026-12-03); code merged, no production image has signed in against a real Keycloak yet
- [x] `[gitops]` key for products another repository releases, so `template-files` does not require the release set (pruefstand, platform-infra request, 2026-12-03)
- [x] product `models` and `compliance` scaffolds
- [x] SEC-1 to SEC-3 a tenant route cannot publish Traefik's internal API (Gateway API plan, Phase 0)
- [x] release 0.38.0

### 0.39.0

- [x] PV-0 ADR 0027 for products
- [x] PV-1 `Guards:` and `Mutant:` headers in baukit
- [x] PV-2 declared-mutant runner and `kani::cover!`
- [x] PV-3 skill `baukit-critical-proofs`
- [x] PV-4 `baukit check` rule `proofs`
- [x] PV-5 strict-profile `kani` lane and example harness
- [x] PV-6 Verus guidance in the skill
- [ ] OB-L13 every emitted metric is used by a dashboard or an alert (rule and Baukit's own metrics done; products follow in the bump wave)
- [x] release 0.39.0
- [ ] PV-7 product rollout

### Later

- [ ] TV-10 reverse direction replay
- [ ] CP-14 AI transparency
- [ ] product-specific models

### Gateway API

Replaces every `Ingress`, `IngressRoute` and `TraefikService` with Gateway API resources. It runs in parallel to 0.39.0
on the branch `task/gateway` and ships after it. The tasks and their acceptance checks are in `gateway-api-plan.md`, a local file next to this one. It is not committed, because it
describes private repositories.

- [x] Phase 1 CRDs and Gateway: GW-1 to GW-6
- [x] Phase 2 policies and permissions: POL-1 to POL-4
- [x] Phase 3 chart, CLI and templates: CH-1 to CH-4, GW-7, DOC-1
- [x] release 0.40.0
- [ ] Phase 4 the repositories that consume baukit: INF-1 to INF-4, PRD-1 to PRD-3
- [ ] Phase 5 remove Ingress: RM-1 to RM-4, and its release

### TypeScript quality

More linters for baukit and its adopters, shipped as one config, with new shared helpers. It runs in parallel on the branch
`task/ts-quality`. The tasks and their acceptance checks are in `typescript-quality-plan.md`, a local file like the one above.

Everything ships in one release, so each product bumps once. `@baukit/async` is a new npm package, so the user publishes it
once by hand.

- [ ] one config for every file, formatting: CF-1 to CF-6, FM-1 to FM-4
- [x] helpers: HP-1 to HP-3
- [x] existing rules: EX-1, EX-2
- [x] own rules: BK-1 to BK-3
- [x] test rules, dead and copied code: TS-1, DC-1 to DC-4
- [x] React and React Native rules, typed routes: RN-1 to RN-3
- [ ] checks for the running apps and the Maestro flows: UI-1 to UI-6
- [ ] Kotlin linter: NA-1
- [ ] trial: the packed lint config over every product, then two full product bumps on branches
- [ ] release 0.41.0
- [ ] product bumps

### Close the plan

A finished plan leaves the repository (user, 2026-12-04).

- [ ] delete `docs/reliability-plan.md` once REL2, its last open item, is done; `scripts/test_gate_template.py` uses the path as a sample
- [ ] ask the user what happens to the items under Later that are still open
- [ ] delete this document, and the mentions of it in `deploy/observability/README.md`, `deploy/chart/baukit-app/README.md` and `lint/README.md`

### Log

- 2026-11-30 Orchestration started. Integration branch `task/assurance` from `50b556e7`. Wave 1 is the
  0.35.0 set, split into seven agents with disjoint files.
- 2026-11-30 Wave 1 running: agents kl, ky, tla, trace, ob1, sbom, cvd. Heavy runs are coordinated with
  the peer session platform-infra-8a, which queues four product gates under `all_locks` for about two
  hours. While hebkit's gate runs, the file `~/.cache/baukit-orchestrator/assurance/pause-heavy`
  holds back the agents' Docker tests. This plan's own full gates queue behind the peer on
  `all_locks`.
- 2026-11-30 Merged TV-1 and TV-2 (trace). Rechecked: baukit-trace tests 18/18 with the feature off
  and on, clippy clean, version coherence (23 crates), regenerated vectors unchanged. Carried to
  TV-E2: the sink stamps `seq` itself, so a Postgres `nextval` sequence needs a new entry point.
  Carried to TV-5: add the `[workspace.dependencies]` entry with baukit-jobs.
- 2026-11-30 D6 decided by the user: no third-party code or binaries copied into baukit or hosted by
  us. Sent to the tla agent.
- 2026-11-30 Merged CP-3 (sbom). Rechecked: `scripts/sbom.sh` writes three CycloneDX SBOMs and an
  OpenVEX document in about 1 s, the VEX tests pass, and the template attest path reuses the existing
  key and verify flags. Accepted advisories get `affected` with an action statement, never
  `not_affected`. Not proven until the first real run: the `gh release upload` step in baukit's
  release and the template's GHCR attest.
- 2026-11-30 CP-5 (cvd) sent back. The default `Policy` URL points at nothing, `Canonical` must name
  every origin that serves the file (the API serves it too), every commit must compile, and the web
  build must prove the static copy. The deadline table matches CRA Art. 14 and 71(2), GDPR Art. 33 and
  34, and BSIG section 32.
- Merged KL-1, KL-2 and KL-4 (kl). Rechecked: `scripts/kyverno-policies.sh all` exit 0, the
  ci-policies and ci-gate tests pass (82) with the pinned tools on PATH as validate.sh sets it, and
  `--render-to` exits before the policy stage, so the two scripts cannot recurse. Steps
  kyverno-policies, workflows, shell-lint and docs-links are green. A policy-only change also selects
  platform-e2e and platform-images, because globs add up and deploy/platform/** maps there; that is
  intended. CLAUDE.md names the new step. python-lint was red on files the merged CP-3 brought in (two
  long lines and an unformatted generate-vex.py plus its template copy); fixed on the integration
  branch, snapshots re-blessed.
- Merged CP-5 (cvd) after the rework. Generated files carry no `Policy` line until the owner publishes
  one. The API copy names both API hosts in `Canonical`, and `baukit check security-txt` fails when
  either is missing. Web and PWA copies have no `Canonical` (optional in RFC 9116) because no
  generated value names those hosts. The agent proved the static copies with a real web `pnpm build`
  and an Expo web export. Rechecked after the merge: CLI clippy clean, CLI nextest 507 passed,
  snapshots re-blessed.
- KY-0 and KY-1 (ky) sent back. A trial merge with KL fails the kyverno-policies step:
  `restrict-tenant-traefik-routes` errors on the all-options profile because the offline run has no
  IngressRouteTCP to list. The CPU limit drop in require-container-resources follows KY-R3.
- D7 decided by the orchestrator under the D1 delegation: trace validation stays on tla2tools 1.7.4
  with our own NDJSON-to-TLA+ converter. Sent TV-0, TV-3 and TV-4 (tla) back to build it, drop the
  CommunityModules pin and replace the downloaded EWD998 smoke with a self-written one. Carried to
  TV-5: the JobLease model's `Owns` lacks the `cancel_requested_at IS NULL` condition that `finish_on`
  has, and `request_cancellation*` and both sweeps need `RETURNING` to emit trace state.
- Merged OB-1 (ob1). TraceContext and the request id scope live in baukit-telemetry. Jobs store the
  enqueuing context in `job_outbox.trace_context` (baukit-jobs migration 0009, template migration
  0016, so a new platform product gets its platform migration as 0017). Each run opens a new `job
  {kind}` root span linked to the enqueuer. The events envelope takes an optional, validated
  `traceparent` (Rust and TypeScript, with vectors), and egress overwrites caller-set trace headers.
  The agent ran the Docker tests of the eight touched crates, 721 of 721 under the lock. Carried to
  OB-6: a job run is a new trace linked to the request, so the end-to-end check follows the span link
  instead of expecting one trace id.
- Took two branches from the peer session platform-infra-8a into 0.35.0: F-52 (Traefik
  `externalTrafficPolicy: Local` and no trusted forwarded headers, with the e2e step
  `client-ip-preserved`) and the template `android-boot` gate step, which rejects unknown `--step`
  names with exit 2. Fixed after the merge: `gate_step_handlers.rs` now passes the CP-5 field
  `issued_on`. CLI nextest 509 passed. The peer is adding an emulator teardown for runs where
  android-boot ran and android-e2e did not finish; it merges before the release. Migration note for
  products: eigenruhe, hebkit, schlauzug and tiefgang keep their own `list_steps` and must add the
  android-boot line, or `baukit doctor` fails.
- Merged KY-0 and KY-1 (ky) after the rework. KY-0 found two limits of offline `kyverno apply`:
  `resource.List` errors on a kind with no object in the context, and a list over all namespaces
  returns only objects without a namespace. `run_cluster_policies.py` now adds an empty stand-in for
  each missing route kind and copies non-tenant Traefik routes with an empty namespace. The policies
  themselves are unchanged. The chart meets the KY-S and KY-R rules by default, and a property test
  runs every values profile. On the integrated tree, kyverno-policies and python-lint exit 0. Carried
  to KL-3: offline runs still miss clashes between two tenant namespaces and every
  `unique-ingress-host-and-path` clash; admission catches both. Open for later waves: a mounted
  secret-file source in baukit-config instead of env `secretKeyRef`, and a `tenant-standard`
  PriorityClass in the cluster (`priorityClassName` defaults to empty, so nothing references it yet).
- TV-0, TV-3 and TV-4 (tla) under D7: the converter (`scripts/trace_to_tla.py`), the inverted
  `TraceIncomplete` invariant with `CHECK_DEADLOCK FALSE`, and the cursor register reproduce all 9
  expected verdicts on 1.7.4. Sent back once more: a state key with a typo and a wrong value was
  accepted, because `Logged` treats a missing key as free. Each event must declare its key sets. Also
  fixed on the integration branch: `test_gate_dependencies` assumed every vector generator is a cargo
  command, which the TV-1 Python generator broke; my TV-1 recheck had not run scripts-tests.
- Merged TV-0, TV-3 and TV-4 (tla) after the second rework. Each trace spec declares per-event `args`
  and `state` key sets. An unknown event, an extra key or a missing `args` key gives a separate
  `invalid at line N` verdict (`*_invalid_at_<N>` goldens) before model checking starts. My own
  probes, a misspelled args key and a wrong value under a correct key, come back invalid at line 2 and
  rejected at line 2. The 13 goldens pass. On the integrated tree, models, python-lint, shell-lint and
  docs-links exit 0. Trace checking joins the gate in TV-6. Carried to 1.8.0: add `-noGenerateSpecTE`
  to `models/check.sh`. Carried to TV-5: the `Owns` gap and `RETURNING` on the cancellation and sweep
  statements.
- All 0.35.0 work is merged on `task/assurance` (44572da0). Workspace checks are green: rust fmt and
  clippy, rust nextest 1386 passed (Docker-gated tests left to the full gate), CLI fmt and clippy, CLI
  nextest 509 passed, baukit-check, ts-install and scripts-tests. Waiting for the peer's reworked gate
  teardown branch (process-tree kill, 30 s grace), then the release train.
- Merged the peer's gate teardown (through 10c8bd31). android-stop runs once whenever android-boot
  started and android-e2e did not finish: cached, deselected, blocked or interrupted. On SIGINT or
  SIGTERM the gate stops starting steps and sends SIGTERM to each running step's process tree, then
  SIGKILL after 30 s (`BAUKIT_GATE_INTERRUPT_GRACE_SECONDS`). Steps stay in the gate's process group,
  so killing the group still stops everything. The first version put steps in their own sessions with
  a 5 s grace; I sent it back. Snapshots re-blessed; the gate template and Android QA hook tests pass
  (40). All 0.35.0 inputs are now in.
- Found by the peer's leitbild gate and confirmed in the template: `test_android.py` passes broker
  settings from the gate env to its unit tests, and `lease_devices` leaves its `pruefstand lease`
  client running after SIGTERM, so a late lease is never released. 4 leases and 6 clients had to be
  cleaned up by hand. Fix (task/as-lease) goes into 0.35.0 before the full gate.
- Merged task/as-lease. The template QA tests strip `BAUKIT_QA_DEVICE_*` and `PRUEFSTAND_*` from the
  inherited env. The lease client runs in the background in both modes. The owner watchdog starts
  right after the client spawns, so a SIGKILL of android-env.sh during `lease --wait` still TERMs the
  client (new test, which fails against the old script). INT/TERM exit through the release trap.
  Checked by me: the diff; the CLI native-QA test and scripts broker/qa tests with broker variables
  exported; the snapshot hash. Known limit: a SIGKILL between the plain client printing its leases and
  the script recording them leaves those leases to the TTL.
- Release prep 5d2bdc79 (`release-train.sh minor`; it first refused because OB-1 had made
  baukit-telemetry a versioned dev-dependency, fixed in 319c3bf7). The full gate on 5d2bdc79 passed
  every lane except rust. One test, baukit-test `container_cleanup` watchdog, timed out at host load
  87 and then passed 3 of 3 runs in about 2 s at low load. rust-check, suite-features and
  examples-test passed. rust-msrv failed: Cargo 1.95 rejects `default-features = false` on an
  inherited dependency whose workspace entry keeps the defaults. ee3a7e07 moves it to the workspace
  entry, and jobs and ops ask for `tokio-metrics`. MSRV, clippy (default and all features) and 513
  tests in the touched crates pass. `cargo tree -e features` shows the same enabled features before
  and after, with and without `--all-features`, so the other lanes did not need a rerun.
- Hosted CI on 43c1be94 failed four Generated fixture jobs in mise setup: the ast-grep 0.51.1 and
  ruff 0.17.4 downloads did not match the lockfile checksums. The upstream assets match the lockfile,
  so the runners got bad bytes; a rerun of the failed jobs passed. PR #49 merged as cb7a90c3, tag
  v0.35.0 pushed. The release run published npm and the GitHub release, but `cargo package
  --workspace` refused `baukit-trace/consumer-recipe`, whose `baukit-trace` dependency was path-only,
  so no crate reached crates.io. The recipe now inherits a new `baukit-trace` workspace entry, and
  `check-version-coherence.py` fails any `baukit-*` normal or build dependency without a version.
  0.35.1 carries the fix; crates.io skips 0.35.0.
- The 0.35.1 full gate on ba6b38ab found three more problems. The watchdog test hung again, this
  time on an idle host: its child's container ran for 600 s and the child never printed the id.
  `connect_when_ready` in baukit-test checked its deadline only after a failed attempt, and
  `PgConnection::connect` has no timeout, so a peer that accepts TCP and never answers the startup
  message held it forever (a probe against a silent listener confirmed the hang). 92fda7d6 bounds
  each attempt to 10 s. Trivy reported new fixable CVEs with no fixed upstream image: sqlite-libs in
  Keycloak 26.8.2 (newest push on quay.io) and pion/dtls in k3s v1.37.2+k3s1, which only the
  disabled spegel registry uses; 315d5672 adds dated entries. The rerun then failed osv on
  GHSA-qxr8-q827-836c (glob 14.0.2 and 14.0.4); the glob overrides now pin 14.0.7.
- Hosted CI on 4d14c2c4 failed osv on GHSA-ghv9-86vm-4v8m (cross-spawn 7.0.6); c6e32069 resolves
  7.1.2 in the TypeScript workspace and both Expo examples. The full gate passed on c6e32069 in
  1645 s. Hosted CI failed mise downloads in six fixture jobs over three attempts: the same ast-grep
  asset gave three different wrong hashes, and one Trivy cosign bundle failed to parse while ten other
  runners verified it. The Expo Android job hit a Maven Central 429. Reruns passed, and PR #50 merged
  as 66f1067e. `baukit-trace` had never been on crates.io, and a trusted publisher can only be added
  to an existing crate, so the owner published it by hand and added the publisher. Tag v0.35.1 then
  published the other 22 crates, all 27 npm packages and the GitHub release.
- 2026-12-01 Wave 2 (0.36.0 set) merged into `task/assurance`: cp (CP-1, CP-6), obl (OB-L1 to OB-L7),
  kysec (KY-2), ob2 (OB-2), tvjobs (TV-5, TV-6), obconf (OB-6 to OB-10), kl2 (KL-3, KL-5), kyrel (KY-3)
  and tve (TV-E1 to TV-E3). Sent back before merging: cp (frameworks, HIPAA mapping, schema retry),
  kysec (Prometheus token Secret exception replaced by the projected token, budget back to 15), ob2
  (describe from constructors, template startup lines, operability findings), tvjobs (P-10 had lost its
  multi-job interleaving; now per-job projection), kyrel (predicted platform-e2e fallout fixed now, not
  in KY-4; template CNPG fields), kl2 (policy check in every product CI, not only strict) and tve
  (template CHANGELOG, platform migration 0017 to 0018). The orchestrator fixed the crate publish
  order (baukit-runtime now depends on baukit-telemetry), python-lint findings that came in with CP-6,
  a chart guard that refused `replicas: 0` (reported by platform-infra-8a), and added cross-spawn 7.1.2
  and glob 14.0.7 overrides to the web and mobile templates. Policy exception budget is 17: the two
  CNPG exceptions name the Job and plugin emptyDir fields CNPG 1.30.2 gives no setting for.
  Open, carried forward:
  - No test admits or denies a really signed image (verify-baukit-images, KY-S9); needs a cluster or
    local-registry test with a throwaway key.
  - KY-S5 does not cover tenant RoleBindings to the edit or admin ClusterRoles, which list secrets.
  - Audit `disallow-secrets-in-env` flags every baukit-app render (env `secretKeyRef`); move to mounted
    files or accept in KY-4.
  - CP catalog revision 2 lacks C5:2026, TR-03161, CCPA regulations, the ISO family, SOC 2, TISAX,
    PCI DSS and CIS Kubernetes; AI Act, Data Act, EAA/BFSG and TDDDG section 25 wait for CP-14, CP-10,
    CP-11 and CP-8. OSCAL is pinned at 1.1.3 while 1.2.3 exists. The schema test retries without a pause.
  - OB-10 readiness conformance covers Postgres only; OB-6 and OB-9 run only in worker flavors; OB-7
    misses routes `compose_api` mounts after `router()`.
  - TV-E2 suite and egress receivers parse the Lamport clock but do not advance it (TV-7). The compose
    `trace` profile exists only for worker products without auth or platform (TV-E4).
    `enqueue_in_transaction` emits Enqueue before commit, so a rollback leaves a harmless phantom.
  - baukit-jobs `listen_wakes_an_idle_runner_within_half_a_second` failed once under load.
  - platform-e2e on 85c0f564 failed 3 suites. `restrict-rbac-escalation` denied the per-Cluster Roles
    from CNPG 1.30.2 and plugin-barman-cloud 0.16.0, now admitted by `cnpg-tenant-roles` (budget 18).
    `validate-hpa` denied every Helm-created HPA target, because the API server's defaulted
    spec.replicas belongs to the Update manager; it now denies server-side apply ownership or an update
    that changes the field. kyverno apply cannot see managedFields or oldObject, so this class of rule
    is only tested in the cluster.
- 2026-12-01 Full gates on 71062afb and 36d9b651, fixes merged into `task/assurance`:
  - secret-scan flagged the JWT test vector in `baukit-test/src/log_hygiene.rs`; path-allowlisted.
  - verus, osv: stale `Cargo.lock` files in `rust/fuzz`, `rust/verus/equivalence` and
    `examples/minimal-api` after OB-2 added telemetry dependencies; refreshed.
  - rust-tests: OB-2's zero registration with `absolute(0)` plus a process-wide `Once` made an auth test
    depend on order. `absolute` is `fetch_max` in the metrics crate, so it never reset live counters;
    the call sites now use `increment(0)` without the guard.
  - platform-images: new CVE-2026-137181 (Grafana, openfga 1.18.3) and CVE-2026-137199 (PostHog,
    cross-spawn 7.0.3) listed with expiry 2027-01-16; Grafana moved to 13.3.2, which still carries the
    openfga finding.
  - Flaky log and span captures: with one registered dispatcher, tracing-core caches a callsite's
    interest from the first thread that hits it, so a thread-local capture lost events whenever a
    parallel test reached the callsite first (13 of 60 runs of the runtime lifecycle test). Every capture
    now goes through `baukit_test::capture_default` or `with_capture`, which register a permanent second
    dispatcher.
  - Three lanes of the 36d9b651 gate failed only because manual cargo runs with the kache wrapper left
    read-only files in `rust/target`; deleting the target directories fixed them.
- 2026-12-01 Added workstream PV at the user's request: products write their own Kani, Verus and
  property tests, but only for critical kernels, guided by a new skill. Three read-only research agents
  covered baukit's own tooling, what adopters get today, and selection criteria; the orchestrator checked
  their claims against the repo. Scheduled as 0.39.0.
- 2026-12-02: merged wave 1 into task/assurance (cpdoc, fxgate, ob3, tv7, walk, audit) and re-blessed.
  The first integration gate never ran: full-gate.sh was edited while bash was reading it. A generated
  auth product failed data-inventory on the 19 audit columns, since CP-4 and CP-7 merged separately;
  task/as-integ classifies them and wires the config-change audit event. Gate after that.
- 2026-12-02: merged task/as-integ (audit inventory rows, config-change audit event, sql-format and
  ruff fixes on the merged base) and task/as-cp15. tve45 round 2 moves DB-committed trace lines into
  the committing transaction after a worker kill lost a claim line; tvemit emits BffSessionFamily and
  SyncPull from production code so a product e2e can validate them.
- TV-7b merged (465e74c2d): saga_trace.rs drives the erasure saga on real Postgres with a real
  WorkerRunner, scripted IdP answers and concurrent product writes; ErasureSagaTrace checks 12 seeds
  in trace_tests; a fence-skip mutation is rejected. WorkerDelete narrowed to the handler: only a
  retryable answer with attempts left requeues. Gate 79d943d3c fixes: baukit-audit listed in
  migrations.toml, testcontainers doc links, continuity ruff format, fuzz lock; audit migration squawk
  fixes delegated (auditmig).
- auditmig merged (8f46d432a): baukit-audit 0001 sets lock/statement timeouts, event_version bigint
  with a u32 CHECK, re-runnable DDL; template copy identical; two Docker tests (range, rerun);
  chain-v1 vectors unchanged (hash encodes the Rust u32).
- CP-8 merged (fec7840f1): consent store in baukit-data-subject (port, Postgres adapter with a
  per-account advisory lock and conditional insert, append-only history, /me/consents, Sec-GPC layer,
  erase and export), consent_changed audit event, analytics-core honours GPC, auth templates migration
  0019 (platform moves 0018 -> 0020), threat-model rows A-07/A-08/E-07/E-08. Orchestrator fix: consent
  migration timeouts and re-runnable DDL; 86 data-subject tests incl. Docker green.
- CP-7b merged (6388bfd11): hub erasure erases the entitlement cache in the receipt transaction,
  platform_erasures table (template 0009, non-auth platform), ErasedSubjectFilter drops late
  entitlement events, HubClient::report_erasure_completed POSTs
  /platform/v1/erasures/{erasureId}/completion; PLATFORM_HUB__API_URL replaces ERASURE_URL; worker
  template NonZeroU32 import fixed for non-auth platform+worker. Template CHANGELOG duplicate 0.36.0
  header removed.
- tvemit merged (a4e793137): baukit-auth SessionTrace (BffSessionFamily emission from the refresh
  service, bounded tab pool t1-t3 with a rejected overflow sentinel) and baukit-sync SyncTrace (one
  ReadRow per row, PageSize in SyncPull.tla); model actions RecoverHead and GraceLapse cite
  service.rs; new must-pass configs via <Name>_*_fixed.cfg in models/check.sh; mutations rejected
  (refresh inline-await, merge_pull_page min->max at page 3). Zero-sized and absent from generated
  products without the feature. Prerequisite for TV-E4/E5.
- TV-E4/TV-E5 JobLease part merged (8e68f95ac): compose trace profile for every backend flavor exports
  baukit_trace_events, and the Playwright stack teardown runs baukit models trace --collect. JobLease
  lines commit with their row, refused writes are emitted, JobLease.tla gains Abandon(s) for a store
  failure during a PostgreSQL outage. Accepted e2e scenarios: two workers, worker kill, PG restart.
  F-05 revert rejected at line 3 after RetentionJobHandler took the runner's traced store. Still open:
  TV-E4 needs one e2e run that validates BffSessionFamily and SyncPull too (tvemit emission merged
  after tve45 forked); TV-E5 needs the suite peer leaving mid-delivery and account deletion during a
  second device's sync, and the remaining _current.cfg reverts caught by their scenarios. Verified by
  me: baukit-jobs and baukit-trace with --include-ignored, models, model-traces, baukit-check, clippy
  --all-features.
- 2026-12-02: merged tvefin (782eaabdb), mcpq, cve3-int into task/assurance. TV-E4 partial: products
  now emit BffSessionFamily (template `with_trace`), and the stack scenario validated BffSessionFamily
  (5 parts) and JobLease (4 parts); SyncPull is not validated because no template exposes a sync pull
  route. TV-E5 partial: `scripts/trace-e2e.sh` drives stack, refresh-cancel, two-workers, worker-kill,
  pg-restart and f05; the reverted JobLease bug is caught by f05, the reverted BffSessionFamily bug is
  not (HTTP/1 does not cancel the handler), and ErasureSaga, MembershipCache, SuiteInbox and
  ClientAccountSwitch have no production emission yet. User decision: web apps deploy to the cluster
  and the homelab from a baukit-owned image, not Vercel; agents web-image and web-deploy started for
  0.37. Full gate on 0e3a208b2 failed on platform-images (CVE-2026-140044, fixed by cve3), publish
  order, docs index and a template rustfmt line (fixed in 375e6da97) and two stale read-only
  targets.
- - 2026-12-02: merged webimg and webdep into task/assurance (9cbcd4bfd). The web app ships as one
  environment-independent nginx image: the entrypoint validates `BAUKIT_WEB_*`, writes
  `runtime-config.json` and fills the CSP origins; the chart's `web.runtime` sets them; the GitOps
  release builds, signs and pins `<app>-web`, promote copies the testing digest and refuses while a
  `REPLACE_ME` is left in production. Clerk and WorkOS overlays leave the issuer as `REPLACE_ME`;
  Clerk   lists the web origin as an authorized party (deployed Clerk web apps could not call the API
  before).   platform-e2e `--suite ingress` and the fixture gates still run on the integration gate. -
  2026-12-02: the suspected baukit-auth bug (detached BFF refresh cut at the request deadline) was a
  stale build: trace images shared one cargo target cache across fixed and reverted variants, and
  rsync   kept old mtimes. `trace-e2e.sh` now gives each variant its own cache and rebuilds the CLI
  from clean   (8afca74a5). On clean builds refresh-cancel's baseline was accepted twice and the
  `bff-inline-refresh` revert rejected twice at IdpRefresh(loggedOut=true). TV-E4/E5 remaining:
  ErasureSaga and MembershipCache emission and their scenarios. Decided: no silent
  `Remove`/`ChangeRole`   or `Login` (a silent hub action lets any stale read pass); the fixture's hub
  stand-in emits them, and   the Postgres trace sequence moves from baukit-jobs into baukit-trace. -
  2026-12-02: main CI red on 1d4ada0b (platform-images): CVE-2026-140044 (busybox) in most Alpine
  images and new PostHog node-tar findings. task/as-cve3 handles all nine; its affected gate waits on
  the heavy locks.
- 2026-12-02, TV-E5 suite scope. tvsuite found no e2e source for the suite models:
  PostgresPlatformInbox emits no trace events in production, the platform template never wires the
  membership cache, and no product calls the link exchange. User decision: SuiteInbox production
  emission and the `suite-peer-leaves` scenario stay in 0.37.0 (agent tvinbox in as-tvsuite);
  MembershipCache-in-template and SuiteLink e2e move to 0.38.0 with TV-E6. Main CI on 1d4ada0b red on
  new image CVEs; as-cve3 also allowlists Falco 0.45.2's OpenSSL QUIC findings (CVE-2026-107494,
  CVE-2026-124709; newest Falco, Wolfi openssl-4.0 4.0.3-r8). Gitleaks flagged the base64 Clerk keys
  from the web merge in the template runtime-config test and the GitOps fixture test; products scan
  their own history, so 91abf779 uses pk_test_example and allowlists the three commits by commit+path.
- 2026-12-02, full gate on as-int 91abf779: all lanes green except platform-images (Falco QUIC
  findings, fixed in as-cve3/PR #54) and verus (equivalence Cargo.lock lacked baukit-audit after CP-4;
  refreshed in d62a4d11). The web image changes passed platform-e2e and every fixture flavor;
  platform-infra-8a told to plan in-cluster and homelab frontend deploys with the BAUKIT_WEB_* values,
  the `# web image` pin and the REPLACE_ME vendor values.
- 2026-12-02, PR #54 merged (3d2312c3); main CI green again. Main merged into as-int (f4c84a65). Verus
  passes after the lockfile refresh. The web pod's liveness and readiness probes differed only in
  period, which passed require-startup-probe without meeting its intent; 842b859a makes web liveness a
  TCP check. platform-infra-8a plans lab-only in-cluster frontends at the 0.37 re-pin (user confirmed
  to the peer; prod waits for the separate cluster).
- 2026-12-03: as-int 677ecd24f passed the full gate (every fixture flavor, trace-e2e scenarios
  included); platform-e2e failed once on falco (shadow-reader Pending at load 124/24, suite unchanged)
  and passed 19/19 on rerun. Ticked TV-E4 and TV-E5: SuiteInbox trace and the suite-peer-leaves and
  delete-during-sync scenarios merged (tvinbox, tvscen2). Also merged for 0.37 from
  platform-infra-8a's 0.36.1 wave: doctor MCP mount through module paths and use items, one rate-limit
  rule for doctor and check security (doctormcp); span errors at WARN with one ERROR line carrying the
  cause chain at the HTTP boundary, a breaking `baukit check` change for products (spanwarn, user
  decision 2026-12-03); tenant LimitRange max via Namespace annotations capped at 8 CPU / 8Gi (lrmax).
  PR #55 allowlisted new alloy, tempo, posthog and k3s image findings on main.
- 2026-12-03: released 0.37.0 (tag v0.37.0 on 410f5303d, PR #56). Gate fixes before the tag: watchdog
  test matched container-id= only at line start, but RUST_TEST_THREADS=1 from the gate made libtest
  print the test name first (8118d72de); the ErasureSaga trace emitter re-read the job status after
  its poll and could log a reclaimed job (098effb2b); the template-files pin check treated a fixture
  literal equal to the version as a pin (pinfix). baukit-audit, @baukit/telemetry-web and
  @baukit/telemetry-native got a manual first publish and trusted publishers; every crate and npm
  package is at 0.37.0.
- 2026-12-03: 0.38.0 batch 1 merged (cpdocs, cp913, cp10, cp11, tv8, ky4). The first full gate on
  31833e036 died with the host: load reached 48,000, one node_exporter used about 20 cores and Docker
  containers hung in Created. The likely cause is a held kernel network lock (not proven);
  node_exporter now reads interface details over netlink instead of /sys (5.9 s against 0.02 s on 44
  interfaces). The second gate passed every step, including platform-e2e, except scripts-tests, which
  was red because docs/README.md lacked the data portability page; fixed in ce1c2c29a and green on
  rerun. The node_exporter change passed platform-validate and has not run in a cluster yet. Batch 2
  is in progress: cp12, cp17, cp18, cp20, ky5, tve6, mcache, scaffold; weblocal is queued.
- 2026-12-03: 0.38.0 batch 2 merged (ky5, cp12, cp17, cp18, cp20, tve6, scaffold, gitopskey, weblocal,
  mcache), head 24d894a52. On k3d at 039c40d60 the tenant-policies and admission suites passed, which
  closes KY-5. postgres-failover and node-drain failed there because the trace workload called the
  wrong Service port; fixed in 6988786e6, rerun queued. The other boxes stay open until their runs
  pass. Queued behind the products' 0.37 bumps: the web, clerk and workos fixtures, six platform-e2e
  suites, and the membership-cache and suite-link trace scenarios with their reverts, which have never
  run. Still owed: the full platform-e2e, the platform fixture gate, the remaining fixture flavors and
  the native Android gate. KY-6 waits for all 13 products to pass `baukit policy check`.
- 2026-12-04: 0.38.0 release commit prepared (8de4e63b3). Gate 1 found a rustdoc error, two dompurify
  advisories, new image findings and a missing retry in the ingress suite; all fixed (2780bad4a). Gate
  2 failed at load 139 on a test container startup timeout, falco and postgres-failover. Its migration
  could not reach the database in three 60 s tries, also after the load dropped, and the artifacts do
  not say why. The suite now prints the database log and the ipset check when it fails. Gate 3 on
  3dce1edf8 passed with 21 steps from the cache and all 20 cluster suites, failover RTO 204 s of 240
  s. Platform fixtures (platform-standalone, platform) passed on cfd9ddee6, as did the nine other
  trace scenarios; membership-cache and suite-link passed on 0c95d9bce with both reverts rejected.
  Open: KY-6 waits for 13 products passing `baukit policy check`; follow-ups are SyncPull row numbers
  across processes and the hub clock in `HubOrganizations`.
- 2026-12-04: User added OB-L13: the linter fails a metric that no dashboard or alert uses. Scheduled
  for 0.39.0.
- 2026-12-04: The gate on 860152323 failed in `falco-audit`. CNPG instances of tenant clusters raised a ticket for each read
  of their own Secrets, and the local alert sink refused the oversized post. The base rule now expects those reads. The user
  added the Gateway API plan, to run in parallel on its own branch; its Phase 0 went into 0.38.0.
- 2026-12-04: The user added the TypeScript quality plan, as one release. It runs in parallel on its own branch.
- 2026-12-04: The user extended that plan with React, React Native, running apps, Maestro and Android. iOS stays out of the release.
- 2026-12-04: Merged SEC-1 to SEC-3 (sec). The policy also covers TraefikService and Middleware
  references. The e2e proof runs in the release gate.
- 2026-12-05: Released 0.38.0 (PR #57, merge 025ab5530, tag v0.38.0). Hosted `Platform e2e` failed
  twice on 8e9c328fc: only the Falco DaemonSet never became ready. 3db287b94 gives Falco its
  production memory (1Gi, `falco-k8saudit` 256Mi) and Grafana 512Mi in the e2e cluster, and `run.sh`
  now prints the reason and logs of every pod that is not ready. Why the old limits failed on the
  hosted runners is not proven. The local `--affected 8e9c328fc` gate passed in 1111 s with no failed,
  skipped or cached steps, and hosted CI passed on the PR head and on main. Not run for 0.38.0: the
  `fixture-gate` trace scenario and the reverts `joblease-attempt`, `bff-inline-refresh`,
  `erasure-any-not-found` and `erasure-lock-free-guard`. Open from the 0.38.0 list: KY-6 waits for all
  13 products passing `baukit policy check`; no Clerk or WorkOS production image has signed in against
  the lab Keycloak yet.
- 2026-12-05: The eight Docker-backed proof mutants ran on 933a4094c (`scripts/proof-mutants.py P-04
  P-08 P-10 P-11 P-13 P-14 sql_lease_predicate_agrees_with_the_mirror
  rejected_session_sql_agrees_with_the_mirror`). Each proof holds on the code and catches its mutant.
  P-10 first gave no verdict because the worktree had no `tla2tools` in `.tools`; after
  `scripts/install-deploy-tools.sh --only tla2tools` it holds and catches `GREATEST($5, attempts)`.
- 2026-12-05: Gate 1 for 0.39.0 on 7d2d30af3 failed on drift since 0.38.0: 16 new findings on aws-cli
  2.40.4, minimatch 11.0.9 and glob 7.2.3 advisories in the generated fixtures, and suite-features
  refusing `cargo clean` because proof-mutants had created rust/target without CACHEDIR.TAG. drift039
  bumped aws-cli to 2.43.3, moved minimatch to 11.0.10 everywhere, made proof-mutants create the
  target dir as cargo does (with a test that fails without it), and ignored GHSA-c6wh-w8c3-cv3g until
  2027-03-05: jest 29 needs glob 7, and glob 14 breaks its coverage; the fix is Expo SDK 58 with jest
  30. The browser connect timeouts and the postgres-failover RTO miss came at load 196. Gate 3 on
  f049e450e passed in 1988 s with no cache, all fixture flavors and every cluster suite. PV-2 and PV-5
  done; their nightly jobs run in hosted CI after the push.
- 2026-12-06, baukit 0.39.0 released: PR #58 merged as 981638d1, tag v0.39.0, release workflow
  47653931855 published crates.io, npm and the GitHub release. Before the tag, flaky039 gave P-16 and
  P-05 strategies that reach their mutants (15/15 and 10/10). Hosted Platform e2e attempt 1 hit two
  502s in api-disruption during a Traefik rollout; cause: kube-router adds a new Traefik pod to the
  backends' NetworkPolicy ipsets after the pod is Ready (1 of 10 rollouts locally, 6 s gap). The user
  chose to ship with it listed as a known issue in deploy/platform/CHANGELOG.md and to fix it in
  0.40.0 with a Traefik startupProbe (gateway plan GW-9).

## Sources

- Cirstea, Kuppe, Loillier, Merz, Validating traces of distributed programs against TLA+ specifications:
  https://arxiv.org/abs/2404.16075
- TLC trace validation notes: https://docs.tlapl.us/using:tlc:trace_validation
- Trace spec template and tools: https://github.com/tracevalidation/trace_validation_tools
- Worked example: https://github.com/tlaplus/Examples/blob/master/specifications/ewd998/EWD998ChanTrace.tla
- etcd raft trace validation: https://github.com/etcd-io/raft/tree/main/tla
- CCF smart casual verification: https://arxiv.org/abs/2406.17455 (CCF moved its models to Lean in
  November 2026; the trace emission stayed)
- MongoDB conformance checking retrospective:
  https://www.mongodb.com/company/blog/engineering/conformance-checking-at-mongodb-testing-our-code-matches-our-tla-specs
- quint-connect: https://github.com/informalsystems/quint-connect
- Kyverno 1.20 release: https://github.com/kyverno/kyverno/releases/tag/v1.20.0
- Kyverno CEL migration guide: https://kyverno.io/docs/guides/migration-to-cel/
- Kyverno CEL libraries (`resource.List`): https://kyverno.io/docs/policy-types/cel-libraries/
- Kyverno CLI apply and test: https://kyverno.io/docs/kyverno-cli/reference/kyverno_apply/,
  https://kyverno.io/docs/kyverno-cli/reference/kyverno_test/
- Offline lookups from rendered resources: https://github.com/kyverno/kyverno/pull/15846
- Policy libraries: https://github.com/kyverno/policies, https://github.com/FairwindsOps/polaris,
  https://github.com/zegl/kube-score/blob/master/README_CHECKS.md,
  https://github.com/stackrox/kube-linter/blob/main/docs/generated/checks.md
- CRA reporting: https://www.enisa.europa.eu/news/the-cra-single-reporting-platform-is-launched; scope
  guidance: https://eur-lex.europa.eu/eli/C/2026/6013
- BSIG (NIS2 implementation): https://www.gesetze-im-internet.de/bsig_2025/
- BSI C5:2026: https://heise.de/-11247658
- ISO/IEC 27701:2025: https://www.dnv.com/news/2025/iso-iec-27701-standard-update-release/
- Data Act switching charges: https://www.bundesnetzagentur.de/SharedDocs/A_Z_Glossar_DataAct_ENG/S/switching-charge.html
- CCPA regulations: https://www.cppa.ca.gov/announcements/2025/20250923.html
- OWASP ASVS 5.0: https://github.com/OWASP/ASVS
- SLSA 1.2: https://slsa.dev/spec/v1.2/whats-new
- 2026-12-01 Released 0.36.0. After the full gate on `9334fa7b`, these went in before the tag:
  the template `gate.py` joins only the lane threads that started (a SIGTERM between two
  `Thread.start` calls raised `RuntimeError`; regression test `InterruptDuringStartTests`); the
  two-worker JobLease trace test waits on a barrier until both workers have claimed; OpenSSL
  CVE-2026-124709 (template web and e2e echo images run `apk upgrade libssl3 libcrypto3`, 14 pulled
  images listed until 2026-12-31); the npm overrides minimatch 11.0.9, ws 7.5.14/8.23.1, terser
  5.51.4 and node-forge 1.4.4 for five GHSA IDs in our lockfiles and the generated ones (11.0.10 was
  under the 24 h `minimumReleaseAge`); CVE-2026-85393 listed for the PostHog image. The affected
  re-gate was red only on read-only kache outputs in `cli/target`; the failed steps passed on rerun.
  Hosted CI needed three runs: corrupt GitHub release downloads (ast-grep checksum, cosign bundle)
  cleared on rerun. Carried to 0.37.0 (in `followups.md`): `rust-msrv` builds with the global kache
  wrapper and leaves read-only files that later sccache steps cannot overwrite; android-boot reads
  host load before the other lanes finish and boots one emulator (peer reports from hebkit and
  schlauzug); `process_claimed_job` awaits the attempt in both match arms and doubles the future;
  `baukit check template-files --update` records on-disk hashes and skips owned files the product
  never copied; the mobile-pwa-auth fixture's osv config carries an unused RUSTSEC-2026-0543 ignore.

2026-12-01, 0.37.0 wave 1 started. Eight agents in `as-*` worktrees cut from 59f21df9: `ob3` (OB-3), `ob4` (OB-4, OB-5), `obl2` (OB-L8 to OB-L12), `tv7` (TV-7, TV-9), `cpdoc` (CP-2, CP-7), `audit` (CP-4), `fxgate` (FX-1, FX-2, FX-5, FX-7) and `fxcode` (FX-3, FX-4, FX-6). Wave 2 holds CP-8, CP-15, TV-E4 and TV-E5: TV-E4 validates the traces TV-7 adds, and CP-15's restore-drill evidence waits for CP-9 in 0.38.0, so in 0.37.0 it covers the `baukit.toml` targets, the failover evidence and the DR runbook. The client debug payload builder is named `buildDebugAttributes`, so OB-L12 and OB-4 agree on it.

2026-12-02, FX merge note. 1f1341c2 is the merge of `task/as-fxcode` although its subject reads like a docs commit: a script committed the conflicted merge with conflict markers in `cli/CHANGELOG.md`, and 9503123c removed them. No other file was affected.
