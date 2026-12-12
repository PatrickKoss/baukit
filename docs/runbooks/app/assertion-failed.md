# BaukitAssertionFailed

## Meaning

An `always!` condition was false, or an `unreachable!` line ran, in the last 15 minutes:
`baukit_assertion_failures_total` grew for one `kind` and `id`. These macros from `baukit-trace`
state invariants the code relies on, such as one live lease per job or a sync cursor that never
moves back. The macro does not panic. It returns `false`, and the code around it takes its error
branch or carries on.

## Impact

The service reached a state its design rules out. What that breaks depends on the id: a second
lease runs a job twice, a regressed cursor sends a client rows it already has. Treat data written
since the first failure as suspect until you know the cause.

## First checks

The alert's own signal first:

```promql triage id=failures-15m expect="> 0"
sum by (service, environment) (baukit:assertion_failures:increase15m{service="<service>", environment="<environment>"})
```

Which assertions fail, and since when:

```promql
sum by (service, kind, id) (increase(baukit_assertion_failures_total{service="<service>", environment="<environment>"}[1h]))
```

Find the call site. The id is the literal in the macro call:

```bash
git grep -n '"<id>"' -- '*.rs'
```

Each failure logs `assertion failed` at `error` with target `baukit::assert`, `assertion.id`,
`assertion.kind`, `code.filepath`, `code.lineno` and the call's own `assertion.*` fields. The same
event is the span event `assertion.failed` on the request or job trace, so open a trace from the
log line to see what led up to it:

```logql
{service="<service>", environment="<environment>"} | json | target="baukit::assert"
```

Check whether a deploy, migration or config change lines up with the first failure.

## Fix

- A deploy started it: roll back, then reproduce the failure in a test. Products call
  `baukit_test::assertions::check()` from their test support, so a test that reaches the state
  fails.
- An outside actor broke the invariant, such as a manual SQL change or a restore: repair the data,
  and record what changed in the incident log.
- The invariant is wrong for a state the system may legitimately reach: fix the assertion in code
  with a test for that state. Do not silence it by removing the call.

The alert clears once no new failure has counted for 15 minutes.

## Escalation

Product team. When the call site is in a baukit crate, also open an issue with the baukit
maintainers and attach the log line and trace.
