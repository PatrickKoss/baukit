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
| M-07 | [ClientAccountSwitch](ClientAccountSwitch/README.md) | `typescript/packages/data-contracts`, `api-runtime` | F-38, F-53, F-54 | C-02 |
| M-08 | [MembershipCache](MembershipCache/README.md) | `rust/crates/baukit-suite/src/platform/plan_organization.rs` | F-39 | P-15 |

## Config convention

The `models` CI step depends on file names, so keep to them.

- `models/<Name>/<Name>.cfg` models the fixed design. TLC must finish with "No error has been found".
- `models/<Name>/<Name>*_current.cfg` models today's code. TLC must report a violated invariant or
  property. A model may have several, one per finding, so each counterexample stays short.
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

`check.sh` uses `$TLA2TOOLS_JAR` (default `~/.local/share/tla/tla2tools.jar`) and `$TLC_WORKERS` (default 4),
runs TLC with `-deadlock` (the models are finite and stop when their bounds are reached), and exits
non-zero if any config gives the wrong verdict.

One config by hand:

```sh
cd models/JobLease
java -XX:+UseParallelGC -cp ~/.local/share/tla/tla2tools.jar tlc2.TLC -workers 4 -deadlock \
  -config JobLease_current.cfg JobLease.tla
```

## Trace validation

A model says what the protocol may do. A trace says what one run of the real code did. Trace validation
asks TLC whether that run is one of the model's behaviors. The code writes one NDJSON line per protocol
step, and a trace spec per model maps each line to the model action with the logged arguments. The
technique follows Cirstea, Kuppe, Loillier and Merz (2024).

| Path | What it is |
|---|---|
| `lib/BaukitTrace.tla` | Shared module: reads the file in `$TRACE` with `ndJsonDeserialize`, keeps the line cursor `l`, defines `IsEvent`, `Silent`, `Logged`, `TraceView`, `TraceTermination` and `TraceAccepted` |
| `<Name>/<Name>Trace.tla`, `<Name>Trace.cfg` | The trace spec: extends the model, instantiates `BaukitTrace WITH traceVars <- vars`, maps each event to its action |
| `<Name>/traces/*.ndjson` | Golden traces. `*_rejected.ndjson` must be rejected, every other `*.ndjson` accepted |
| `smoke/EWD998Chan.sources` | sha256 pins for the tlaplus/Examples EWD998 trace example (commit `1648ea47`) and tlapm's `TLAPS.tla`. `trace-check.sh` downloads them into `.tools/trace-smoke/EWD998Chan/`, checks each digest and writes a `_rejected` copy with line 3 changed, as a smoke test of the jars |

The `_rejected` files play the role `_current.cfg` plays for models: they prove the trace spec can fail.

Each line takes two TLC steps. The first is silent: the model may take one action the code cannot log,
such as lease expiry, or stutter. The second must match the line at the cursor. A behavior that matched
n lines is therefore 2n+1 states deep, and `TraceAccepted` reads acceptance from TLC's diameter.

The `<Name>Trace.cfg` sets `SPECIFICATION TraceSpec`, `CONSTRAINT TraceTermination`, `VIEW TraceView`,
`POSTCONDITION TraceAccepted` and `CHECK_DEADLOCK FALSE`, plus the model's constants.

### Trace line schema v1

One JSON object per line, keys in this order, no whitespace:

```json
{"v":1,"model":"JobLease","seq":3,"clock":3,"node":"w1/s2","event":"Claim","args":{"attempt":2,"worker":"w1"},"state":{"attempt":2,"locked_by":"w1","status":"running"}}
```

`seq` counts lines in the file from 1, `clock` is a Lamport clock, `node` names the emitter. Cross-process
traces add a `vc` object (node to integer). Keys inside `args` and `state` are sorted. Values are strings,
integers, booleans, arrays and objects; there is no null and no float, and an absent value is an absent
key. A `state` key the line omits leaves that model variable unconstrained.

### Running

```sh
sh models/trace-check.sh                              # every golden trace
sh models/trace-check.sh models/JobLease/traces       # one directory
sh models/trace-check.sh path/to/run-42.ndjson        # one file
```

The script runs one TLC per file with `-workers 1` and the depth-first queue
(`-Dtlc2.tool.queue.IStateQueue=StateDeque`), `$TRACE_CHECK_JOBS` files at a time (default 4) through
`xargs -P`, each under a `$TRACE_CHECK_TIMEOUT` second budget (default 120, GNU `timeout`). The classpath
is `$TLA2TOOLS_JAR` and `$COMMUNITY_MODULES_JAR` (defaults `.tools/bin/tla2tools` and
`.tools/bin/community-modules`, installed by `scripts/install-deploy-tools.sh --only tla2tools` and
`--only community-modules`) plus `models/lib`. The depth-first queue flag is passed only when the jar has
`tlc2/tool/queue/StateDeque.class`.

The pinned tla2tools 1.7.4 cannot run trace specs yet: it has no `POSTCONDITION` or `VIEW` in configs, and
no CommunityModules release loads on it (`NoClassDefFoundError: tlc2/value/impl/KSubsetValue`). Until the
1.8.0 release ships, run the script with `TLA2TOOLS_JAR` pointing at a 1.8.0 build.

For a trace that is rejected but should be accepted, the script prints the first line no behavior could
match, then reruns TLC until the cursor reaches that line and prints the matching prefix that
`-dumpTrace json` writes. The script exits non-zero if any file gets the wrong verdict.

## Pairing with code

A model is only as good as its match with the code. Every model README lists the code each action stands
for. The paired state-machine test drives the real implementation with the same actions and checks the same
invariants. When you change the code a model maps to, update the model in the same PR.
