# Telemetry specification

**Status:** Adopted.
**Home:** this repository.

All backends built on baukit MUST conform. Conformance is enforced by `baukit-test` fixtures and a dashboard lint job in CI, not by review taste.

## 1. Resource attributes

Every process sets, via `baukit-telemetry`:

| Attribute | Example | Rule |
|---|---|---|
| `service.name` | `example-api` | `<product>-<process>`; process is one of `api`, `worker`, `migrate`, `seed`, `agent` |
| `service.version` | `1.4.2` | Cargo package version |
| `service.commit` (custom) | `a1b2c3d` | short git SHA, injected at build time |
| `deployment.environment.name` | `production` | one of `local`, `testing`, `staging`, `production` |
| `product` (custom) | `example` | product identity, stable across all its processes |

The OTel Collector adds the Kubernetes attributes `k8s.namespace.name`, `k8s.pod.name`, `k8s.deployment.name` and `baukit.workload` (the pod's `baukit.dev/workload` label) to spans at collection time. The application never sets them.

## 2. Metrics

Prometheus exposition on the operations listener at `/metrics`. The naming divergences found in section 8.1 of the analysis are resolved as follows.

### 2.1 HTTP server (owned by `baukit-http`, recorded exactly once)

| Metric | Type | Labels |
|---|---|---|
| `http_requests_total` | counter | `method`, `route`, `status` |
| `http_request_duration_seconds` | histogram | `method`, `route`, `status` |
| `http_requests_in_flight` | gauge | `method`, `route` |
| `http_requests_shed_total` | counter | `reason` (`concurrency`) |

Rules:

- The duration metric name is **singular** (`http_request_duration_seconds`).
- `status` is the raw numeric status code as a string (`"200"`, `"404"`). Status classes are derived in queries and recording rules, never stored as labels.
- `route` is always the matched route template (`/users/{id}`), never the raw path. Requests that match no route use `route="unmatched"`.
- `method` is uppercase and bounded to known HTTP methods; anything else becomes `OTHER`.
- Histogram buckets (seconds): `0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1, 2.5, 5, 10, 30`. The `30` bucket matches the default request timeout, so timed-out requests land below `+Inf`.
- `http_requests_in_flight` counts requests that hold a concurrency permit. Requests waiting for one are not counted.
- `http_requests_shed_total` counts requests that got no concurrency permit within the queue timeout and were answered with `503` and `Retry-After: 1`. Shed requests also appear in `http_requests_total` with `status="503"`.
- Application-prefixed HTTP metric names (for example `sl_http_*`) are forbidden.

### 2.2 Build info

Every process emits `build_info{version, commit, rust_version} = 1` (gauge).

### 2.3 Database pool (owned by `baukit-ops` when the database feature is enabled)

| Metric | Type |
|---|---|
| `db_pool_connections_max` | gauge |
| `db_pool_connections_idle` | gauge |
| `db_pool_connections_in_use` | gauge |
| `db_pool_acquire_duration_seconds` | histogram |
| `db_pool_acquire_timeouts_total` | counter |

### 2.4 Workers

| Metric | Type | Labels |
|---|---|---|
| `worker_job_runs_total` | counter | `job_kind`, `outcome` (`success`, `failure`, `retry`, `cancelled`) |
| `worker_job_duration_seconds` | histogram | `job_kind` |
| `worker_queue_oldest_age_seconds` | gauge | `queue` |
| `worker_queue_depth` | gauge | `queue`, `status` (`pending`, `running`, `failed`) |
| `worker_lease_expired_total` | counter | `queue` |
| `worker_job_deferrals_total` | counter | `job_kind` |

`job_kind` and `queue` values are static identifiers defined in code, never derived from payload data.

`worker_queue_oldest_age_seconds` is the time since `run_after` of the oldest due pending row of the runner's job types; rows scheduled for later count as zero. Runners sample it and `worker_queue_depth` every 15 s by default.

### 2.5 Label rules

Forbidden as label values anywhere: raw URL paths, user identifiers, email addresses, tokens, error message text, trace IDs, request IDs, and provider payload fields. Every label's value set must be bounded and known at build time.

Domain metrics are product-owned, use the product name as prefix (for example `fittrack_sync_conflicts_total`), and follow the same label rules. A product histogram gets its buckets from `TelemetryBuilder::histogram_buckets`; without them it is exposed as a summary.

### 2.6 Remote MCP (owned by `baukit-mcp`)

| Metric | Type | Labels |
|---|---|---|
| `mcp_requests_total` | counter | `status` |
| `mcp_request_duration_seconds` | histogram | none |
| `mcp_authentication_policy_decisions_total` | counter | `outcome` (`allowed`, `inactive`, `insufficient_scope`, `grant_required`, `unavailable`, `limited`) |
| `mcp_authentication_policy_duration_seconds` | histogram | none |
| `mcp_introspection_cache_requests_total` | counter | `outcome` (`hit`, `miss`) |
| `mcp_tool_calls_total` | counter | `tool`, `outcome` (`success`, `error`, `denied`, `unknown_tool`) |
| `mcp_tool_duration_seconds` | histogram | `tool` |

These metrics cover authorization and execution on `/mcp`. Status uses exact
numeric HTTP codes. Token values, subjects, and tool arguments are never labels.
Mounting the MCP router registers `mcp_requests_total` as one zero series without
`status` and an empty `mcp_request_duration_seconds`, so both are in a scrape
before the first request.
The three duration histograms use the buckets of `http_request_duration_seconds`.
`tool` is a name from the tool catalog the server was built with. A call naming
no catalog tool counts once as `tool="unknown"`, `outcome="unknown_tool"`.
Building the server registers each catalog tool at zero for `success`, `error`
and `denied`, plus an empty duration histogram. A denied call records no
duration. Each call logs one `mcp tool call` line with `tool`, `outcome` and
`duration_ms`, inside an `mcp tool` span.
MCP quota decisions use `http_rate_limit_decisions_total` with scope `mcp` and
outcomes `allowed` or `limited`.

### 2.7 Process and runtime (owned by `baukit-telemetry`)

| Metric | Type | Labels |
|---|---|---|
| `process_cpu_seconds_total` | gauge | none |
| `process_resident_memory_bytes` | gauge | none |
| `process_open_fds` | gauge | none |
| `process_max_fds` | gauge | none |
| `process_start_time_seconds` | gauge | none |
| `tokio_runtime_workers` | gauge | none |
| `tokio_runtime_alive_tasks` | gauge | none |
| `tokio_runtime_global_queue_depth` | gauge | none |
| `tokio_runtime_busy_seconds_total` | gauge | none |

`baukit-telemetry` reads the `process_*` values from `/proc/self` every 5 seconds, so they are missing on systems without `/proc`. CPU seconds and busy seconds are monotonic but exported as gauges because the `metrics` facade only has integer counters; `rate()` works on them as usual. `process_start_time_seconds` is the time telemetry was initialized. The `tokio_runtime_*` gauges use only metrics that stable Tokio exposes without `tokio_unstable`, and appear when `TelemetryBuilder::init` runs inside a Tokio runtime.

### 2.8 Identity key caches (owned by `baukit-auth` and `baukit-suite`)

| Metric | Type | Labels |
|---|---|---|
| `auth_key_cache_requests_total` | counter | `source` (`oidc`, `ticket`), `result` (`fresh`, `stale`, `fetched`, `failed`) |

`fresh` and `stale` count lookups served from the cache. `fetched` and `failed` count fetches, once each, however many lookups waited. For `ticket`, `failed` also counts a lookup refused because no usable key set is cached. A rising `stale` or `failed` rate means the issuer's JWKS endpoint is unreachable while verification still runs on cached keys.

### 2.9 Outbound HTTP (owned by `baukit-egress`)

| Metric | Type | Labels |
|---|---|---|
| `egress_requests_total` | counter | `destination`, `status`, `outcome` (`success`, `unavailable`, `timeout`, `rate_limited`, `revoked`, `permanent`, `circuit_open`, `saturated`, `canceled`) |
| `egress_request_duration_seconds` | histogram | `destination` |
| `egress_circuit_state` | gauge | `destination` (`0` closed, `1` half-open, `2` open) |
| `egress_circuit_transitions_total` | counter | `destination`, `to` (`closed`, `half_open`, `open`) |
| `egress_destination_info` | gauge | `destination`, `server_address` (a configured host or wildcard, `user-chosen`, `other`), always `1` |

`destination` is the name passed to `GuardedClient::new` or `UnguardedCalls::new` (`oidc`, `idp`, `hub`, `suite-peer`, `expo`, `keycloak-admin`, `mcp-introspection`, or a product provider name), never a host. `status` is the numeric response status, or `none` when no response arrived. `GuardedClient` construction registers `egress_requests_total{destination}` at `0` and an empty `egress_request_duration_seconds{destination}`, so both families are in a scrape before the first request; that zero series has no `status` or `outcome`. Each call to `execute` or `execute_stream` adds one `egress_requests_total` sample, including calls refused by an open circuit or a full in-flight cap. Each `GuardedConnector::connect_tunnel` adds one too, always with `status="none"`, and no duration. Each call through `UnguardedCalls::count`, for a library that opens its own connection such as an SMTP client, adds one with `status="none"` and no duration, and `canceled` marks a call the caller dropped. Each call through a `GuardedGrpcChannel` adds one when it ends: `status` is the HTTP status, `outcome` follows the gRPC status, and `canceled` marks a call the caller dropped before the first message. `egress_request_duration_seconds` measures the time to the response headers of requests that were sent and uses the HTTP buckets from 2.1. `egress_circuit_state` is the worst state across the `(scheme, host, port)` breakers of one destination. A breaker reports open until the next call moves it to half-open, so a destination nobody calls keeps reporting open.

`egress_destination_info` is set when a client is built. `server_address` is the host of an operator's `AllowedEndpoint` an entry of the client's `with_host_allowlist`, with a wildcard entry as written, or a host given to `with_named_host` or `UnguardedCalls::new`. An IPv6 address has no brackets. A client without any of them, or with a tenant's endpoint, reports one series with `user-chosen`. A client lists at most 20 hosts and then `other`. The `egress.request` span follows the same rule: `server.address` is the configured host or wildcard, otherwise `user-chosen`, and `server.port` is present only next to a configured host. No other egress metric carries a host.

### 2.10 Push (owned by `baukit-push`)

| Metric | Type | Labels |
|---|---|---|
| `push_notifications_total` | counter | `outcome` (`delivered`, `accepted`, `token_dead`, `rejected`, `failed`) |
| `push_receipts_total` | counter | `outcome` (`delivered`, `token_dead`, `rejected`) |

`ExpoPushSender::send` adds one sample per notification per call. `accepted` is with the provider and waiting for its receipt, `token_dead` is a `DeviceNotRegistered` rejection, `rejected` is any other provider refusal, and `failed` counts the notifications left unsent by a failed provider request. Receipts settled later by `poll_pending_receipts` are not counted. Tokens, owners and device ids are never labels.

### 2.11 Suite events (owned by `baukit-suite`)

| Metric | Type | Labels |
|---|---|---|
| `suite_deliveries_total` | counter | `outcome` (`delivered`, `retry`, `deferred`, `rejected`, `unauthorized`, `revoked`, `disabled`, `withheld`) |
| `suite_events_ingested_total` | counter | `outcome` (`granted`, `no_rule`, `capped`, `duplicate`, `rejected`, `unauthorized`) |
| `suite_emission_skipped_total` | counter | `reason` (`invalid`, `timeout`, `storage`) |
| `suite_cleanup_failures_total` | counter | none |
| `platform_member_reads_total` | counter | `outcome` (`stored`, `outdated`, `hub_unavailable`, `refused`, `budget_spent`, `too_many_members`, `failed`) |
| `platform_member_requests_oldest_age_seconds` | gauge | none |
| `platform_member_requests_checked_timestamp_seconds` | gauge | none |

The names are fixed. The product comes from the scrape labels (`service`, `environment`), not from a name prefix. `suite_deliveries_total` counts each peer delivery attempt, and `deferred` means an open egress breaker held it back. `withheld` means the product held the event back before any call. `suite_emission_skipped_total` counts live events that never reached the jobs outbox. `suite_cleanup_failures_total` counts hourly cleanup runs that hit a storage error.

The three `platform_member_*` metrics exist only in a worker that runs the jobs of `platform::member_copy`. `platform_member_reads_total` counts the reads of members from the hub. `outdated` means a newer write overtook the read, so the copy did not take its answer. The sweep of the member copy sets the two gauges every five minutes, in the process that ran it. The age is that of the oldest member the copy still has to read, 0 when there is none. With several workers, trust only the age whose `checked` time is recent.

### 2.12 Sync (owned by `baukit-sync`)

| Metric | Type | Labels |
|---|---|---|
| `sync_pull_rows_total` | counter | none |
| `sync_push_mutations_total` | counter | `outcome` (`applied`, `duplicate`, `conflict`, `rejected`) |
| `sync_conflicts_total` | counter | `table` |

`merge_pull_page` adds the rows of every page it returns. The product's push handler calls
`baukit_sync::metrics::record_push_mutation(SyncTable, PushOutcome)` once per mutation; a conflict
also counts in `sync_conflicts_total` under the table name the product fixed in code, and
conflicts and rejections log one line with `table` and `outcome`. The product calls
`baukit_sync::metrics::describe` at startup, because no sync type is built on every path; it
registers the pull counter and every push outcome at zero. `open_pull_window` runs in a
`sync pull` span.

### 2.13 Authentication decisions (owned by `baukit-auth`)

| Metric | Type | Labels |
|---|---|---|
| `auth_decisions_total` | counter | `outcome` (`allowed`, `denied`), `reason` (`verified`, `missing_token`, `invalid_token`, `expired_token`, `unavailable`, `misconfigured`) |

`establish_principal` and the `Principal` extractor count each bearer verification once,
inside an `authenticate` span that carries `enduser.authenticated` and `auth.decision`. A
denial logs `bearer authentication denied` at `info` with the reason only. The token and the
verifier's error text never reach `info`. The first `AuthState` built in a process registers
every pair at zero.

### 2.14 Erasure and data subject requests (owned by `baukit-erasure` and `baukit-data-subject`)

| Metric | Type | Labels |
|---|---|---|
| `erasure_steps_total` | counter | `step` (`product_erase`, `operator_fence`, `identity_inline`, `identity_job`), `outcome` (`success`, `retry`, `failure`) |
| `data_subject_requests_total` | counter | `kind` (`erasure`, `export`), `outcome` (`accepted`, `replayed`, `conflict`, `failed`) |

Each saga step runs in an `erasure step` span with a `step` field and logs one `erasure step`
line with `step` and `outcome`; a retry or failure logs at `warn`. Retryable and deferred
identity job errors count as `retry`. A data subject request logs its intake with `kind`,
`outcome` and, once accepted, the operation id. Subjects, subject hashes and client ids are
never labels or `info` fields. The first `PostgresErasureStore` and the first
`PostgresDataSubjectStore` built in a process register every pair at zero.

### 2.15 Credential vault (owned by `baukit-credential-vault`)

| Metric | Type | Labels |
|---|---|---|
| `credential_vault_operations_total` | counter | `op` (`encrypt`, `decrypt`, `seal`, `open`), `outcome` (`success`, `not_found`, `decryption_failed`, `invalid_configuration`, `storage`) |

Every `CredentialCipher` operation counts once and runs in a `credential_vault {op}` span. A
failed operation logs at `warn` with `op` and `outcome`; a successful one logs at `debug`.
Scope ids, field names and values are never labels or fields.
The first `CredentialCipher::parse` in a process registers every operation with the four
cipher outcomes at zero.

Renewals of provider tokens, owned by the `token-renewal` feature of `baukit-integrations`:

| Metric | Type | Labels |
|---|---|---|
| `integration_token_renewals_total` | counter | `outcome` (`renewed`, `superseded`, `disconnected`, `refused`, `try_later`, `answer_lost`, `unreadable`, `misconfigured`, `not_stored`) |

Each request to a token endpoint counts once, when its renewal ends. `unreadable`, `misconfigured` and
`not_stored` log at `warn`, the others at `info`, with `outcome` and `attempt`. A rising `attempt` with
`unreadable` means that the adapter no longer understands the provider. Owners, scopes and tokens are
never labels or fields. The first `TokenRenewals` in a process registers every outcome at zero.

### 2.16 Readiness (owned by `baukit-ops`)

| Metric | Type | Labels |
|---|---|---|
| `readiness_check_status` | gauge | `check` |

Each `/readyz` run sets the gauge of every registered check to `1` when it passed and `0`
when it failed or timed out. `check` is the registration name. A failed check logs
`readiness check failed` at `warn` with `check` and `status`; the error text goes to `debug`.
A check appears after the first `/readyz` run.

### 2.17 Background loop heartbeat (owned by `baukit-runtime`)

| Metric | Type | Labels |
|---|---|---|
| `background_loop_last_success_timestamp_seconds` | gauge | `loop` |
| `background_loop_started_timestamp_seconds` | gauge | `loop` |
| `background_loop_interval_seconds` | gauge | `loop` |

`baukit_runtime::supervised_loop` sets this gauge to the Unix time of each successful
iteration. When the loop starts, it sets the other two to its start time and to the interval of its
`LoopSpec`. A loop that never succeeded has a start and no last success. The service dashboard shows the
age per loop, and `BaukitBackgroundLoopStale` fires when the last success, or the start of a loop without
one, is older than three intervals plus five minutes. A failed iteration logs `background loop iteration failed` at
`warn` with `loop_name`, and its error text at `debug`.

### 2.18 Audit log (owned by `baukit-audit`)

| Metric | Type | Labels |
|---|---|---|
| `audit_chain_verifications_total` | counter | `outcome` (`intact`, `broken`, `error`) |
| `audit_chain_broken_tenants` | gauge | none |
| `audit_chain_last_verified_timestamp_seconds` | gauge, Unix time at which this process last set `audit_chain_broken_tenants` | none |
| `audit_archive_runs_total` | counter | `result` (`completed`, `incomplete`, `waiting`, `failed`) |
| `audit_archive_oldest_due_age_seconds` | gauge | none |
| `audit_archive_oldest_due_updated_timestamp_seconds` | gauge, Unix time at which this process last set `audit_archive_oldest_due_age_seconds` | none |
| `audit_archive_broken_chains` | gauge | none |
| `audit_archive_last_verified_timestamp_seconds` | gauge, Unix time at which this process last set `audit_archive_broken_chains` | none |
| `audit_archive_oldest_held_age_seconds` | gauge, longest time that an archived object stayed after it could have been deleted | none |
| `audit_archive_oldest_held_updated_timestamp_seconds` | gauge, Unix time at which this process last set `audit_archive_oldest_held_age_seconds` | none |
| `audit_archive_refused_timestamp_seconds` | gauge, Unix time at which this process last stopped because a store does not belong to its database | none |
| `audit_archive_claimed_timestamp_seconds` | gauge, Unix time at which this process last claimed its stores | none |

`ChainVerification::verify_all` adds one sample per tenant and then sets
`audit_chain_broken_tenants` to the number of tenants with a broken chain, and the timestamp with it. If it
could not read a chain, it returns an error, and it sets the two gauges only when it found a break. The pass
runs once a day in one of the workers, so each worker keeps the result of its own last pass. The result that
counts is the one with the newest timestamp. A break logs `audit chain broken` at `error` with the reason and the first failing
`seq`; the tenant id goes to `debug`. Tenant ids are never labels.

### 2.19 Runtime assertions (owned by `baukit-trace`)

| Metric | Type | Labels |
|---|---|---|
| `baukit_assertion_failures_total` | counter | `kind` (`always`, `unreachable`), `id` |

A false `always!` or a reached `unreachable!` adds one sample and logs `assertion failed` at `error`
with target `baukit::assert`, which is also the span event `assertion.failed`. `id` is the string
literal of the macro call, so its values are bounded by the source, never by runtime data. The
counter appears with its first failure; `baukit:assertion_failures:increase15m` counts that first
sample too.

### 2.20 Feature flags (owned by `baukit-flags`)

| Metric | Type | Labels |
|---|---|---|
| `baukit_feature_flag_evaluations_total` | counter | `key`, `variant` (empty when the provider names none), `reason` (`STATIC`, `DEFAULT`, `TARGETING_MATCH`, `SPLIT`, `CACHED`, `DISABLED`, `UNKNOWN`, `ERROR`) |

Every evaluation through `baukit_flags::Flags` adds one sample and the span event
`feature_flag.evaluation` with the OpenTelemetry feature-flag attributes. Keys come from the product's
`flags.toml` and variants from its flag file, so both are bounded by the source.

### 2.21 Secret reload (owned by `baukit-runtime`)

| Metric | Type | Labels |
|---|---|---|
| `secret_reloads_total` | counter | `outcome` (`changed`, `rejected`) |
| `secret_reload_rejected` | gauge, 1 while the last poll rejected the files, else 0 | none |
| `secret_reload_last_success_timestamp_seconds` | gauge, Unix time of the last poll that found usable files | none |

`reload_secrets` polls every 10 seconds. A poll that finds nothing new updates the two gauges and counts
no reload. `rejected` rises when polls start to fail and when the reason changes, not on every poll.
The heartbeat `background_loop_last_success_timestamp_seconds{loop="secret_reload"}` continues during a
rejection, so it shows a stuck loop only. File names are in the logs.

### 2.22 Loaded credentials (owned by `baukit-telemetry`)

| Metric | Type | Labels |
|---|---|---|
| `credential_issued_timestamp_seconds` | gauge, Unix time from which the credential is valid | `credential` |
| `credential_expiry_timestamp_seconds` | gauge, Unix time at which the credential expires | `credential` |

The adapter that parses a certificate or token calls `baukit_telemetry::record_credential_lifetime` each
time it starts to use a new one. `credential` is the name of a file or setting. An adapter that reads a
credential only when a request needs it does not report it, because it would look expired while idle.

### 2.23 Data keys (owned by `baukit-credential-vault`)

| Metric | Type | Labels |
|---|---|---|
| `data_key_age_seconds` | gauge, time since the active key of the ring became active | `ring` |
| `data_key_root_key_age_seconds` | gauge, time since the current root key first wrapped a data key of the ring | `ring` |
| `data_key_rotation_overdue_seconds` | gauge, how long the most delayed step of the rotation is past its due time, else 0 | `ring` |
| `data_key_rows` | gauge, rows that the key version seals | `ring`, `version` |
| `data_key_state_changes_total` | counter | `ring`, `change` (`created`, `prepared`, `activated`, `retired`, `rewrapped`, `deleted`) |
| `data_key_unopenable_keys` | gauge, data keys that neither root key opens | `ring` |
| `data_key_unopenable_rows` | gauge, rows that the last reseal could not open | `ring` |

The `managed-keys` feature exports them from every instance that runs the rotation, so aggregate with
`max`, except for the counter. A ring that rotates only on request exports no
`data_key_age_seconds`. It still exports the age of its root key. `version` grows by one
per rotation and a process reports the versions that it saw, so the label stays small. A pass that fails
updates no gauge after the failure. `background_loop_last_success_timestamp_seconds` shows that.

### 2.24 Maintenance (owned by `baukit-ops`)

| Metric | Type | Labels |
|---|---|---|
| `maintenance_deleted_rows_total` | counter | `table` |
| `maintenance_purges_total` | counter | `table`, `outcome` (`success`, `failed`, `absent`, `cancelled`) |

The `maintenance` feature counts each purge of the daily run once. `table` comes from the purge list in the
code, so the label stays small. `absent` means that the database has no such table. A product without a
worker runs the purges in a CronJob, which nothing scrapes. Its counts are in the log of the Job, and a
failed purge fails the Job.

The alerts and the dashboard read the state of that CronJob from kube-state-metrics:
`kube_cronjob_created`, `kube_cronjob_next_schedule_time`, `kube_cronjob_spec_suspend`,
`kube_cronjob_status_active`, `kube_cronjob_status_last_schedule_time` and
`kube_cronjob_status_last_successful_time`. Baukit does not export them. The linter allows these names and no
other `kube_*` metric.

### 2.25 Panics (owned by `baukit-telemetry`)

| Metric | Type | Labels |
|---|---|---|
| `panics_total` | counter | `file`, `line` |

The panic hook adds one sample per panic, also for one that the HTTP server or the job runner
catches, and logs `panicked` at `error` with target `baukit::panic`, `code.filepath` and
`code.lineno`. The labels name the source line that raised the panic, so the source bounds their values.
Neither the metric nor the line has the text of the panic, because it can hold user data. The
counter appears with its first panic; `baukit:panics:increase15m` counts that first sample too. A process
that ends before the next scrape leaves only the log line.

### 2.26 Incoming webhooks (owned by `baukit-http`)

| Metric | Type | Labels |
|---|---|---|
| `webhook_requests_total` | counter | `sender`, `status` (`none` without an answer), `outcome` (`success`, `unavailable`, `timeout`, `rate_limited`, `revoked`, `permanent`, `canceled`) |

A route counts when it carries the layer of `count_webhooks` or `count_webhooks_by`. `sender` is a name from code
or operator config, the same as the route's `[ingress.<name>]` entry in `data-inventory.toml`, and never a value
of the request. `count_webhooks` registers its sender at `0`, without `status` and `outcome`.
`baukit-suite` counts `/platform/inbound` under the configured hub source, and `/suite/inbound/{linkId}` and
`/suite/links/{remoteLinkId}/revoke` under the registered peer. A peer that is not registered is `unknown`.

`outcome` follows the response status with the words of `egress_requests_total`. A bad signature answered with
`401` is `revoked`, an unusable event answered with `422` is `permanent`. `canceled` marks a call that ended
before the route answered. Anyone can call these routes, so only `success` shows that the sender itself called.

## 3. Logs

- JSON to stdout in deployed environments; human-readable format in local development. The switch follows `deployment.environment.name`.
- Required fields: `timestamp` (RFC 3339), `level`, `message`, `target`, plus `trace_id`/`span_id` when inside a span and `request_id` when inside a request.
- Loki labels are bounded to: `service`, `environment`, `namespace`, `level`. The label is **`service`**, not `service_name`. Everything else, including `trace_id` and `request_id`, stays in the log body as fields.
- Scrubbed by default: `Authorization` headers, cookies, tokens, passwords, email addresses, request/response bodies, and provider payloads.

## 4. Traces

- OTLP export to the collector endpoint taken from `OTEL_EXPORTER_OTLP_ENDPOINT`.
- W3C Trace Context propagation, inbound and outbound.
- `baukit-http` extracts `traceparent` from every request and scopes the request id, which
  `baukit_telemetry::current_request_id` reads.
- `baukit-egress` injects `traceparent` and `tracestate` for its `egress.request` client span on every
  outbound request, replacing any the caller set.
- The `http.request` span has kind `server` and the `egress.request` span kind `client`. All other spans,
  jobs included, have kind `internal`.
- Work that runs later keeps the trace through a span link, not a parent, so a retry hours later
  starts its own trace instead of stretching the request's:
  - `NewJob::new` captures `traceparent`, `tracestate` and `request_id` into
    `job_outbox.trace_context`. The runner runs each attempt in a new root span named `job {kind}`
    with a link to the captured context and `request_id` back in scope for its log lines.
  - The event envelope carries an optional `traceparent`. `baukit-suite` sets it to the delivery span
    when it sends an event, and the receiver's `suite ingest` span links to it. An envelope without
    the field parses as before.
- The collector pairs these two kinds into `traces_service_graph_request_total` before it samples. See the
  [observability stack](../../deploy/platform/observability-stack/README.md#service-graph).
- HTTP server spans are named `{METHOD} {route template}`.
- Explicit flush on shutdown, completed before the drain deadline.
- Sampling: 100% while traffic is low. Introduce tail-based, error/latency-biased sampling in the collector (not in applications) only when volume forces it.

## 5. Retention budgets (starting points)

Metrics 30 days, logs 14 days, traces 7 days. Adjust them from observed cost and incident value.

## 6. Conformance

- `baukit-test` ships a conformance test: boot the service, scrape `/metrics`, assert the section 2 names and labels exist, and assert no forbidden names (plural duration, app-prefixed HTTP metrics) appear.
- Dashboards, recording rules, and alerts in `deploy/observability/` are linted in CI against the names in this file.
- Changes to this specification are SemVer-relevant for `baukit-telemetry` and `baukit-http` and require a migration note in the release.
