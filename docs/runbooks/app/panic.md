# BaukitPanic

## Meaning

The service panicked in the last 15 minutes: `panics_total` grew for one `file` and `line`. An
integer overflow, an index past the end, a failed `unwrap` or a `panic!` does that. Release builds
stop on overflow too, because every workspace sets `overflow-checks = true`.

## Impact

The process goes on in most cases. A request that panics answers 500 and the next one is served. A job
that panics fails its attempt with `last_error = 'panicked'` and runs again until its attempts are
used up. A supervised task starts again, or shuts the process down once its restarts are used up.

## First checks

The alert's own signal first:

```promql triage id=panics-15m expect="> 0"
sum by (service, environment) (baukit:panics:increase15m{service="<service>", environment="<environment>"})
```

Which lines panic, and how often:

```promql
sum by (service, file, line) (increase(panics_total{service="<service>", environment="<environment>"}[1h]))
```

A path without `src/` at its start, such as `jiff-0.2.1/src/span.rs`, is in a dependency, and
`library/` is Rust's standard library. The caller in your code is then in the trace.

Each panic logs `panicked` with target `baukit::panic`, `code.filepath`, `code.lineno` and the ids of
the trace it happened in. Neither has the text of the panic, because it can hold user data:

```logql
{service="<service>", environment="<environment>"} | json | target="baukit::panic"
```

A process that ended before Prometheus scraped it leaves only this log line, so check it also when the
metric shows nothing. `increase` also misses a panic when a restarted container counts up to the value
from before the restart again, because Prometheus sees no change. Then check whether a deploy lines up with the first panic, and whether one job
kind or one route has all of them:

```logql
{service="<service>", environment="<environment>"} |~ "job handler panicked|request handler panicked"
```

## Fix

- A deploy started it: roll back, then reproduce the panic in a test.
- An overflow: decide what the line should do with that value. `checked_*` returns an error to the
  caller, `saturating_*` stops at a limit, and `wrapping_*` is for hashes and ring indices. Do not turn
  `overflow-checks` off; the wrong number then goes on into the data.
- A job panics on every attempt: fix the code, then retry the failed jobs. See
  [worker-jobs-failed](worker-jobs-failed.md).

The alert clears once no new panic has counted for 15 minutes.

## Escalation

Product team. When the line is in a baukit crate, also open an issue with the baukit maintainers and
attach the file, the line and the trace.
