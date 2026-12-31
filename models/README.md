# TLA+ protocol models

Each directory holds one model. `docs/adr/0027-verification-strategy.md` says which tool covers which
property, and `docs/verification.md` says how to run them. A model abstracts a protocol that spans processes,
transactions, tabs or devices, where a unit test only ever sees one interleaving. TLC checks every
interleaving of a small instance.

| ID | Model | Code | Findings | Paired code-level test |
|---|---|---|---|---|
| M-01 | [SyncPull](SyncPull/README.md) | `rust/crates/baukit-sync` | F-06, F-07 | P-11 |
| M-02 | [JobLease](JobLease/README.md) | `rust/crates/baukit-jobs` | F-05 | P-10, K-17 |
| M-03 | [BffSessionFamily](BffSessionFamily/README.md) | `rust/crates/baukit-auth/src/browser_session` | F-11, F-27 | C-07 |
| M-04 | [SuiteLink](SuiteLink/README.md) | `rust/crates/baukit-suite/src/services/link.rs` | none | suite link tests |
| M-05 | [SuiteInbox](SuiteInbox/README.md) | `rust/crates/baukit-suite/src/platform/postgres.rs` | none | suite inbox tests |
| M-06 | [ErasureSaga](ErasureSaga/README.md) | `rust/crates/baukit-erasure` | F-40, F-42 | P-14, K-22, K-23 |
| M-07 | [ClientAccountSwitch](ClientAccountSwitch/README.md) | `typescript/packages/data-contracts`, `api-runtime`, `auth-native`, `purchases-core` | F-38, F-53, F-54, F-64, account switch | C-02, `account-switch.property.test.ts` in `auth-native` and `api-runtime` |
| M-08 | [MembershipCache](MembershipCache/README.md) | `rust/crates/baukit-suite/src/platform/plan_organization.rs` | F-39 | P-15 |
| M-09 | [KeyRotation](KeyRotation/README.md) | `rust/crates/baukit-credential-vault/src/managed` | none | credential vault tests |
| M-10 | [SendOnce](SendOnce/README.md) | `rust/crates/baukit-push/src/delivery_claim.rs`, `rust/crates/baukit-push/src/postgres.rs`, `rust/crates/baukit-push/src/memory.rs` | none | `send_once_trace.rs` |
| M-11 | [ClientSync](ClientSync/README.md) | `typescript/packages/sync-client/src/conformance*.ts`, `typescript/packages/data-contracts/src/refused-rows.ts` | none | sync conformance cases |
| M-12 | [EntitlementReconcile](EntitlementReconcile/README.md) | `rust/crates/baukit-suite/src/platform/cache.rs` | none | `entitlement_reconcile_trace.rs` |
| M-13 | [CreditSpend](CreditSpend/README.md) | `rust/crates/baukit-suite/src/platform/credits.rs` | none | `credit_spend_trace.rs` |
| M-14 | [JwksFlight](JwksFlight/README.md) | `rust/crates/baukit-auth/src/key_flight.rs` | F-03 | P-03, `verifier/trace_tests.rs` |
| M-15 | [ErasedPartitionOwner](ErasedPartitionOwner/README.md) | `typescript/packages/data-contracts/src/partition-owner.ts` | F-38 | `partition-owner.test.ts`, its property test, `partition-refusal-restart.test.ts`, `partition-owner-trace.property.test.ts`, `browser-session-lost-erasure.test.ts` and `erased_session_tests.rs` |
| M-16 | [ProviderGrant](ProviderGrant/README.md) | `rust/crates/baukit-integrations/src/token_renewal`, `rust/crates/baukit-credential-vault/src/version.rs` | none | `token_renewal/trace.rs` |
| M-17 | [IdempotencyLifecycle](IdempotencyLifecycle/README.md) | `typescript/packages/api-runtime/src/idempotency.ts`, `rust/crates/baukit-http/src/idempotency` | none | `idempotency-trace.property.test.ts` in `api-runtime` |
| M-18 | [Lease](Lease/README.md) | `rust/crates/baukit-test/src/protocol.rs`, and the lease tables of products | none | `lease_trace.rs` and `lease_conformance.rs` in `baukit-test` |
| M-19 | [GrantRevoke](GrantRevoke/README.md) | `rust/crates/baukit-auth/src/client_grant/check.rs`, `recheck.rs` and `recheck/postgres.rs` | none | `grant_revoke_trace.rs` in `baukit-auth` |
| M-20 | [AuditArchive](AuditArchive/README.md) | `rust/crates/baukit-audit/src/archive_job`, with the consent stream and the marked deletes | none | `archive_job/cleanup/trace_tests.rs` in `baukit-audit` |
| M-21 | [SuiteDelivery](SuiteDelivery/README.md) | `rust/crates/baukit-suite/src/domain/probe.rs`, `services/delivery.rs` and `adapters/postgres/probe.rs` | none | `support/delivery_trace.rs`, `delivery_probe_wait.rs` and `support/delivery_probe.rs` in `baukit-suite` |
| M-22 | [DataSubjectOperation](DataSubjectOperation/README.md) | `rust/crates/baukit-data-subject` | none | `server/operation_trace.rs` in `baukit-data-subject` |
| M-23 | [PendingAction](PendingAction/README.md) | `rust/crates/baukit-auth/src/client_grant/recheck.rs`, `recheck/postgres.rs`, `pending_action/postgres.rs`, `pending_action/postgres/send.rs` and `pending_action/postgres/cleanup.rs` | none | `pending_action_trace.rs` in `baukit-auth` |
| M-24 | [ArchiveOwner](ArchiveOwner/README.md) | `rust/crates/baukit-audit/src/archive_job/ownership.rs` and `postgres_ownership.rs` | none | `archive_job/ownership/trace_tests.rs` in `baukit-audit` |
| M-25 | [ArchiveHoldBack](ArchiveHoldBack/README.md) | `rust/crates/baukit-audit/src/archive_job/service.rs` and `partial.rs` | none | `archive_job/service/trace_tests.rs` in `baukit-audit` |
| M-26 | [ClientSyncBase](ClientSyncBase/README.md) | `typescript/packages/data-contracts/src/revisioned-writes.ts` and `rust/crates/baukit-http/src/precondition.rs` | none | `revisioned-writes.test.ts` and `revisioned-writes-trace.property.test.ts` in `data-contracts` |
| M-27 | [RequestQueue](RequestQueue/README.md) | `typescript/packages/sync-client/src/requests` | none | `requests-send.property.test.ts` and `requests-trace.property.test.ts` in `sync-client` |
| M-28 | [MemberCopy](MemberCopy/README.md) | `rust/crates/baukit-suite/src/platform/member_copy` | rejected designs | `tests/member_copy/trace.rs` and the other tests of `tests/member_copy` in `baukit-suite` |

## Config convention

The `models` CI step depends on file names, so keep to them.

- `models/<Name>/<Name>.cfg` models the fixed design. TLC must finish with "No error has been found".
- `models/<Name>/<Name>*_current.cfg` models today's code. TLC must report a violated invariant or
  property. A model may have several, one per finding, so each counterexample stays short. For a protocol
  that was modelled before its code, such as KeyRotation, it models a rejected design.
- `models/<Name>/<Name>_*_fixed.cfg` models the fixed design under other settings and must pass too. For
  example, `BffSessionFamily_outages_fixed.cfg` checks that a session survives two database outages, and
  `BffSessionFamily_dead_owner_fixed.cfg` checks that another request takes over from a process that died.
- Anything else, such as `models/<Name>/residual/*.cfg`, is a reproduction kept for reference. CI does not
  run it. The model's README says what it shows.

When a fix lands, the matching `_current.cfg` keeps describing the old code: it is the evidence that the
model can see the bug. Delete it only if the model changes so that the old behaviour no longer exists in it.

Every config uses small constants so TLC finishes in seconds. The plan's budget is under 5 minutes per
config.

## Running

```sh
sh models/check.sh                 # every model
sh models/check.sh JobLease        # one model
```

`check.sh` prints each result with its seconds when that run ends, and starts the longest runs first. It takes the
durations of passed runs from `$TLC_DURATION_CACHE` (default `baukit/tlc-durations.tsv` in the user's cache folder).

`check.sh` uses `$TLA2TOOLS_JAR` (default `.tools/bin/tla2tools`, the version the gate pins, installed by
`scripts/install-deploy-tools.sh --only tla2tools`) and `$TLC_WORKERS` (default 4), runs TLC with `-deadlock` (the models are finite and stop when their bounds are reached), and exits
non-zero if any config gives the wrong verdict.

Up to four configs run side by side, each in its own JVM. One JVM gets several workers, the others one each. Under the gate
all of them share the step's cores.

One config by hand:

```sh
cd models/JobLease
java -XX:+UseParallelGC -cp ../../.tools/bin/tla2tools tlc2.TLC -workers 4 -deadlock \
  -config JobLease_current.cfg JobLease.tla
```

## Inductive invariants

`models/apalache.sh` proves with Apalache that the `IndInv` of JobLease and SyncPull holds at any
depth, not only up to the TLC constants. For each model it checks that `Init` implies `IndInv`, that
`IndInit` (all states where `IndInv` holds) and one step of `Next` keep it, and that `IndInv` implies
`Safety`. Two checks guard the proof itself: `IndInit` must reach a non-trivial state, and
`IndInvWeakened`, with one lemma dropped, must fail. `$APALACHE_JAR` names the launcher and
`$APALACHE_HEAP` the JVM heap (default `4g`). The gate step is `models-inductive`.

## Proof headers

Each model starts with a header that names its plan id, the code it guards and a change TLC must
catch:

```tla
\* M-02: the lease and claim fence of one job_outbox row.
\* Guards: rust/crates/baukit-jobs/src/lease.rs
\* Mutant: models/JobLease/JobLease.tla: `old` -> `new`
\* Omits: rust/crates/baukit-jobs/src/store.rs::cleanup_terminal_jobs (deletes ended rows, which no slot can claim)
\* Synced: 9e8376f60b1ede4589a89ada8c29132e4b862ce6
```

`python3 scripts/list-proofs.py --check` and `baukit check proofs` check the header. The grammar is
in [verification targets](../docs/verification.md#proof-headers).

A `Mutant:` line may end in `` with <Config>``, the config that catches it, without `.cfg`. The default is the
config named after the model. `python3 scripts/proof-mutants.py M-02` runs the mutants of one model, and
`models/check.sh Name/Config.cfg` checks one config.

`Omits:` names a function the model leaves out and why. Another module in the directory that declares
variables needs its own header.

`Synced:` names the commit where the model last matched the code. A test run ties a model to the
code only through the traces it happens to write, so a model can keep passing after the code
moved on. `baukit models stale` and `python3 scripts/list-proofs.py --stale` list, per model and
SMT check, the commits since that sha that touched a `Guards:` path or a file that emits the
model's trace events. The report never fails: most such commits leave the model true. For each
listed commit, decide whether the model still holds, update the model from the code if it
describes old code, and move `Synced:` only after the model passes again. In a shallow clone that
lacks the sha, the report says so and lists nothing for that model.

## Trace validation

A model says what the protocol may do. A trace says what one run of the real code did. Trace validation
asks TLC whether that run is one of the model's behaviors. The code writes one NDJSON line per protocol
step, and a trace spec per model maps each line to the model action with the logged arguments. The
technique follows Cirstea, Kuppe, Loillier and Merz (2024).

| Path | What it is |
|---|---|
| `../scripts/trace_to_tla.py` | Converter: turns one NDJSON trace into a generated `TraceData` module that defines `TraceLog`, the trace as a tuple of records |
| `lib/BaukitTrace.tla` | Shared module: extends `TraceData`, keeps the line cursor `l`, defines `IsEvent`, `Silent`, `Logged`, `LoggedIn`, `Chosen`, `HasKeys`, `TraceIncomplete` and `TraceProgress` |
| `<Name>/<Name>Trace.tla`, `<Name>Trace.cfg` | The trace spec: extends the model, instantiates `BaukitTrace WITH traceVars <- vars`, maps each event to its action |
| `<Name>/traces/*.ndjson` | Golden traces. `*_rejected_at_<N>.ndjson` must be rejected with line N as the first unmatched line, `*_invalid_at_<N>.ndjson` must fail the event schema first at line N, every other `*.ndjson` accepted |
| `smoke/Counter/` | A tiny counter model with one accepted and one rejected trace, as a smoke test of the converter, the library and TLC |

The `_rejected_at_<N>` files play the role `_current.cfg` plays for models: they prove the trace spec can
fail, and at the right line.

Objects become functions from key strings to values, so `r.key` and `r["key"]` both work, also for keys
such as `a-b` that are not TLA+ identifiers. TLA+ strings hold only printable ASCII plus tab, newline,
return and form feed, so the converter writes every other character as `\uXXXX` (UTF-16, as in JSON) and
doubles each backslash. A model compares strings in that form, which is why traces should log plain ASCII
ids. The converter rejects null, floats, duplicate keys, empty lines and any `v` other than 1, naming the
line. TLC integers are 32-bit, so values outside that range convert but fail in TLC.

Each step either matches the line at the cursor and moves the cursor, or takes a silent action the code
cannot log, such as lease expiry, and leaves the cursor where it is. `baukit check model-traces` fails
on an action of `Next` that no trace-spec definition with `IsEvent(` names, unless a
`\* trace: not observed (reason)` comment sits directly above its definition.

Acceptance is an inverted invariant, because TLC 1.7.4 has no `POSTCONDITION`. It also lets TLC stop at the
first behavior that matches the whole trace. `TraceIncomplete` is violated exactly when a behavior moved the cursor past
the last line, so TLC reporting that violation (exit code 12) means the whole trace was matched, and
`trace-check.sh` reports it as accepted. A clean TLC run ("No error has been found") means no behavior got
there, and the trace is rejected. A prefix match never counts: one extra line no behavior can match makes
the whole file rejected. When the batch runner is off, the output has a `note` line with the reason.

Each trace spec passes `Schema <- TraceSchema`, which maps every event to `[args |-> keys, state |->
keys]`, plus `optional |-> keys` for state keys a line may omit, and states `ASSUME TraceSchemaValid`. A
line with an unknown event, a key outside its event's sets, or a missing `args` or `state` key stops TLC
before model checking and prints
`"trace schema error n: problem"`. trace-check.sh reports that as `invalid at line n`, not as a
rejection. Without this check a misspelled state key would turn its `Logged` comparison off, and the
line would match anything.

`TraceProgress`, the cfg's `CONSTRAINT`, prints `<<"trace cursor", n>>` each time the cursor reaches a new
furthest line. On a rejected trace the last value is the first unmatched line.

The verdict of a rejected line ends with the values that did not fit, for example `rejected at line 2: hi is 7 in
the trace, the model expects 1`. The library prints them as `"trace mismatch n: text"`, up to five for a line. It
knows only values that the spec compares through these operators:

- `Logged(r, k, v)`: the key `k` of the record `r`, when the line has it, equals `v`.
- `LoggedIn(r, k, vs)`: the same with a set of allowed values.
- `HasKeys(r, ks)`: the line has all these keys.
- `Chosen(r, k, v)`: the comparison of `Logged` without a message, for a value that the spec guesses under `\E`.

A plain `=` or an action whose guard is false gives only the line number.

The `<Name>Trace.cfg` sets `SPECIFICATION TraceSpec`, `CONSTRAINT TraceProgress`, `INVARIANT
TraceIncomplete` and `CHECK_DEADLOCK FALSE`, plus the model's constants.

### Trace line schema v1

One JSON object per line, keys in this order, no whitespace:

```json
{"v":1,"model":"JobLease","seq":3,"clock":3,"node":"w2/s3","event":"Claim","args":{"attempt":2,"claim":2,"worker":"w2"},"state":{"attempt":2,"lease_live":true,"locked_by":"w2","status":"running"}}
```

`seq` orders the line, `clock` is a Lamport clock, `node` names the emitter. In a single-process trace
`seq` counts lines from 1. An event that commits in PostgreSQL takes its `seq` from
`nextval('baukit_trace_seq')` in the statement that writes the row, so events from several processes
merge in commit order; a local event after it repeats that `seq` and follows it by `clock`. Cross-process
traces may add a `vc` object (node to integer). Keys inside `args` and `state` are sorted. Values are strings,
integers, booleans, arrays and objects; there is no null and no float, and an absent value is an absent
key. A line must carry every `state` key of its event. Only a key the trace spec lists under `optional`
may be absent, and it then leaves that model variable unconstrained. When a key is required only in some
cases, the action says so with `HasKeys(logline.state, {...})`, and a line without it is rejected.

### Running

```sh
sh models/trace-check.sh                              # every golden trace
sh models/trace-check.sh models/JobLease/traces       # one directory
sh models/trace-check.sh path/to/run-42.ndjson        # one file
```

For each file the script runs `python3 -I scripts/trace_to_tla.py` into a scratch directory from
`mktemp -d`, so no generated module lands in the repo, then one TLC with `-workers 1`. The classpath is
`$TLA2TOOLS_JAR` (default `.tools/bin/tla2tools`, installed by `scripts/install-deploy-tools.sh --only
tla2tools`), `models/lib` and the scratch directory. `$TRACE_CHECK_JOBS` files run at a time (default 4)
through `xargs -P`, each under a `$TRACE_CHECK_TIMEOUT` second budget (default 120, GNU `timeout`).

The script prints one `ok` or `FAIL` line per file. For a rejected trace that should be accepted it prints
the offending line. It exits non-zero if any file gets the wrong verdict or fails to convert.

A trace in `models/<Name>/traces/` is checked against `models/<Name>`. A trace in any other directory is
checked against the model the directory is named after, so `sh models/trace-check.sh
"$BAUKIT_TRACE_DIR"/JobLease` checks what a paired test just wrote.

### Paired tests in the gate

`make model-traces` (gate step `model-traces`, CI job "TLA+ trace validation") runs the paired tests
in one parallel `cargo nextest run --features trace-validation --run-ignored all` with
`BAUKIT_TRACE_DIR` set to a scratch directory, checks every fresh trace, then checks the golden traces. The tests start PostgreSQL through
Testcontainers, so the step needs Docker. `trace_tests` in `scripts/ci-gate.sh` lists the pairs as
`<crate>:<test>`; today that is P-10 (`baukit-jobs:postgres_state_machine`) and the two-worker merge
(`baukit-jobs:postgres_trace_two_workers`) for JobLease. The second writes its merged trace, which must be
accepted, and a copy with one claim moved after the job's next event, which must be rejected. The step
then runs the TypeScript C-02 test in `@baukit/data-contracts` and the account switch tests in
`@baukit/auth-native` and `@baukit/api-runtime`, which write ClientAccountSwitch traces through
`@baukit/trace-validation`. In `@baukit/data-contracts` it also runs `partition-owner-trace.property.test.ts` for
ErasedPartitionOwner and `revisioned-writes-trace.property.test.ts` for ClientSyncBase. In `@baukit/sync-client` it
runs `requests-trace.property.test.ts` for RequestQueue. A change under `models/`, `rust/crates/`, the template OpenAPI
documents, `scripts/trace_to_tla.py`, `typescript/packages/data-contracts/`,
`typescript/packages/auth-native/`, `typescript/packages/api-runtime/`, `typescript/packages/sync-client/` or
`typescript/packages/trace-validation/` selects the step.

A model of one entity can still check a trace that mixes many. When `<Name>/<Name>Trace.project` names an
`args` key, `trace-check.sh` splits each trace by that key's value
(`scripts/trace_to_tla.py --project`), checks every part as a trace of its own, and reports the part
that fails first at its line in the whole trace. The model's README must say why the split is sound;
see `JobLease/README.md`.

### Model-based tests

A model-based test generates a random sequence of operations, runs it against a plain reference model
in the test and against the real store, and compares every answer and the stored state after each
step. A mismatch shrinks to the shortest sequence that still fails, and the test prints it as
`minimal sequence: [...]`. Rust tests build on `proptest-state-machine` (a `ReferenceStateMachine`
whose `sequential_strategy` a `TestRunner` drives), TypeScript tests on `fc.commands` from fast-check.

| Test | Real store | Traced model |
|---|---|---|
| `baukit-jobs/tests/postgres_state_machine.rs` | `PostgresJobStore` | JobLease |
| `baukit-auth/src/browser_session/session_family_model.rs` | `PostgresSessionStore` | BffSessionFamily |
| `baukit-erasure/tests/saga_model.rs` | `PostgresErasureStore` with the identity worker | ErasureSaga |
| `baukit-sync/tests/sync_model.rs` | the pull window, page merge and tombstone purge | SyncPull |
| `baukit-suite/tests/inbox_model.rs` | `PostgresPlatformInbox` | SuiteInbox |
| `baukit-ratelimit/tests/state_machine.rs` | the memory and Redis stores | none |
| `@baukit/sync-client` `src/sync-model.test.ts` | a client loop over Dexie and over memory | none |

The PostgreSQL and Redis tests are `#[ignore]` and need Docker. The traced ones write NDJSON under
`BAUKIT_TRACE_DIR` and are listed in `trace_tests`, so `model-traces` checks every generated
sequence against the TLA+ model as well. The session family test sits inside the crate because the
store it drives is crate-private.

### Collecting traces from several processes

`baukit models trace --collect <dir>` reads every `*.ndjson` file under `<dir>`, at any depth, and
merges each model's lines. They sort by `seq`, then `clock`, then `node`, then file and line number.
Database events have unique `seq` values, so the first key alone orders them. A local event shares the
`seq` of the last database event its process wrote and sorts after it by `clock`. Two lines that still
tie come from different processes and are concurrent, so `node` and file position only make the order
repeatable. The command then splits each model by the `args` key its `<Name>Trace.project` names
(`job` for JobLease) into `<out>/<Name>/<value>.ndjson`, with `all.ndjson` for a model without that file.
`--out` defaults to `<dir>.split` and is emptied first. Last it runs `models/trace-check.sh` on the
parts (`--models` points at another `models/` directory) and exits 1 on the first rejected file in path
order, printing its `FAIL` line, the offending line and its event. A missing directory or a line
without `seq`, `clock`, `node`, `model` or `args` exits 2.

`baukit models coverage <dir>` fails when a model, or an event of its trace spec, has no line in the traces
that a test run wrote under `<dir>`.

## Pairing with code

A model is only as good as its match with the code. Every model README lists the code each action stands
for. The paired state-machine test drives the real implementation with the same actions and checks the same
invariants. When you change the code a model maps to, update the model in the same PR.
