---
name: baukit-log-analysis
description: Read a Baukit service's Loki logs through `baukit observe`: top errors by message, the lines behind them, and their `trace_id` followed into Tempo, with every result redacted. Use when triaging an alert needs the errors behind a metric, when a trace id from a log or a user report needs explaining, or when someone asks what a service logged in a window.
---

# Analyse the logs of a service

The output is a short list: the errors that dominate the window with their counts, one representative line each, and what the trace of that line shows. Every query runs through `baukit observe`, so the results are redacted and logged as evidence.

## What the logs hold

`docs/platform/telemetry-spec.md` in the Baukit checkout fixes the shape:

- Stream labels are only `service`, `environment`, `namespace` and `level`. Select on them; everything else is a field inside the line.
- Lines are logfmt or JSON with `msg`, `route`, `request_id` and `trace_id` fields. Parse them with `| logfmt` or `| json` before you group by a field.
- A query without a stream selector is refused. Never select on `service_name`; it is not a label here.

## Run a LogQL query

`baukit observe query` runs a `triage` block by id. Runbook triage blocks are the first choice. For a question the runbook does not ask, write the block into a scratch directory and pass it with `--runbooks`:

````markdown
<!-- .observe/queries/logs.md -->
```logql triage id=top-errors
sum by (msg) (count_over_time({service="<service>", environment="<environment>", level="error"} | logfmt [<window>]))
```

```logql triage id=error-lines
{service="<service>", environment="<environment>", level="error"} |~ "pool timed out|statement_timeout"
```
````

```sh
baukit observe query --runbooks docs/runbooks --runbooks .observe/queries --template top-errors --set service=api --set environment=production --set window=1h
baukit observe query --runbooks docs/runbooks --runbooks .observe/queries --template error-lines --set service=api --set environment=production --window 1h
```

`query` fills only the placeholders you pass with `--set`; `--window` bounds the time range of a log query. A log query returns at most 100 lines and prints the first five. A metric query over logs (`count_over_time`, `rate`) prints one line per series.

## Patterns

| Question | LogQL |
|---|---|
| Top errors in the window | `sum by (msg) (count_over_time({service="<service>", environment="<environment>", level="error"} \| logfmt [<window>]))` |
| Errors per route | `sum by (route) (count_over_time({service="<service>", environment="<environment>", level="error"} \| logfmt [<window>]))` |
| Lines of one error | `{service="<service>", environment="<environment>", level="error"} \|= "pool timed out"` |
| One request | `{service="<service>", environment="<environment>"} \| logfmt \| request_id="<id from a line>"` |
| Error rate over time | `sum(rate({service="<service>", environment="<environment>", level="error"}[5m]))` |
| JSON lines | replace `\| logfmt` with `\| json` |

Write the id from a line into the block by hand; only `<service>`, `<environment>`, `<namespace>` and `<window>` are placeholders.

## Follow a trace

Take the `trace_id` field of a representative line and fetch the trace:

```sh
baukit observe trace 4bf92f3577b34da6a3ce929d0e0e4736
```

It prints the span count, the services and every span with an error status. Tempo keeps every error trace and every trace slower than one second, so a trace id from an error line resolves. The failing span names the operation: a `db.query` span points at SQL, an egress span at a destination, a handler span with no failing child at the handler itself.

## Redaction

`baukit observe` replaces emails with `[email]`, and bearer and API tokens, cookies and the values of user, subject, owner, tenant, device and token fields with `[redacted]`, in the terminal and in `.observe/evidence.ndjson`.

- Never use `--raw` in an agent session. It refuses to run off a terminal.
- Do not copy lines from Grafana or `kubectl logs` into a report or transcript; they are not redacted.
- Report counts of users or tenants, never ids.
- A line that shows personal data after redaction is a finding: name the field, not its value, so the redaction list or the logging call gets fixed.

## Verify

- Each error in the summary has a count from a `count_over_time` query and one redacted line.
- Each trace you cite came from a `trace_id` in such a line.
- The evidence log holds every query you cite.

The `evals/` directory holds a recorded case that the nightly `skill-evals` step replays through `baukit observe`.
