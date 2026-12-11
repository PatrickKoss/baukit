---
name: baukit-alert-triage
description: Triage a firing Baukit alert from its runbook and `baukit observe` evidence into hypotheses, blast radius, a timeline, ruled-out causes and a report, proposing fixes but running nothing that changes state. Use when an alert fires, when someone pastes an alert name or an Alertmanager webhook body, or when a receiver hands over a payload file.
---

# Triage a firing alert

The output is a triage report: what is broken, since when, for whom, the most likely cause with its evidence, the causes you ruled out, and the commands a person should run next. You read; a person changes things.

Related skills:

- `baukit-metrics-analysis` for RED and USE breakdowns, burn rates and week-over-week comparisons.
- `baukit-log-analysis` for top errors, `trace_id` correlation and redaction.
- `baukit-postmortem` once the incident is over.

## Arguments

Read them from `$ARGUMENTS` (Claude Code passes the text after `/baukit-alert-triage`; in Codex, take them from the request).

| Argument | Default | Meaning |
|---|---|---|
| alert | none | An alert name such as `BaukitEgressCircuitOpen`, or `--payload FILE` with an Alertmanager webhook body. One of the two is required. |
| `--window DURATION` | `15m` | The window that fills `<window>` in the runbook queries, at most `24h`. |
| `--out FILE` | `.observe/triage-<alert>.md` | Where the report goes. |

Started with `--payload`, run without asking anything: a receiver may call this skill with no person watching. Started with an alert name, ask only for what the runbook placeholders need and the alert does not carry (`service`, `environment`, `namespace`).

## Rules

- Never run a command that changes state: no `kubectl delete`, `rollout restart`, `scale` or `edit`, no `flux suspend` or `resume`, no Alertmanager silence, no SQL write. Put each such step in the report under "Proposed actions" for a person.
- Query only through `baukit observe`. It sends only GET requests, caps the window at 24 hours, the series at 50 and the log lines at 100, and redacts emails, tokens, cookies and user, owner, tenant and device identifiers.
- Never use `--raw`. It refuses to run off a terminal anyway, and raw output in a transcript is personal data.
- A claim in the report cites the evidence line it rests on. "Probably the database" without a query result is not a finding.

## 1. Read the alert and the runbook

Reach the services first. Without an ingress, port-forward Prometheus to `127.0.0.1:9090`, Loki to `127.0.0.1:3100`, Tempo to `127.0.0.1:3200` and Alertmanager to `127.0.0.1:9093`, or pass `--prometheus-url`, `--loki-url`, `--tempo-url` and `--alertmanager-url`.

```sh
baukit observe alerts
baukit observe runbook BaukitEgressCircuitOpen
```

`alerts` lists every active alert with its labels and start time. Note which other alerts fired in the same hour; they often share the cause. The runbook's `## Meaning` says what the expression measures and `## Impact` what users see.

## 2. Run the triage blocks

```sh
baukit observe triage --alert BaukitEgressCircuitOpen --window 1h
baukit observe triage --payload alert.json
```

Triage fills `<service>`, `<environment>` and `<namespace>` from the alert labels and runs every `triage` block of the runbook. Each result ends with its `expect` verdict:

- `met`: the alert's signal still holds. Go on.
- `not met`: it recovered, or the alert fired on stale data. Say which, from the alert's start time and the value now.
- `no value to compare`: the query returned nothing. The series may be missing, which is a finding in itself (a scrape target down, a renamed label).
- `skipped, no value for <service>`: the alert lacks that label. Rerun that block with `baukit observe query --template ID --set service=api --set environment=production --set window=1h`; `query` fills only what you pass with `--set`.

Every query appends a record to `.observe/evidence.ndjson`: the query, its time range, a hash of the redacted result and its first lines. Keep the file; the report and the postmortem cite it.

## 3. Form hypotheses

Write two to four candidate causes before you look further. For each, name the result that would confirm it and the one that would rule it out. Start from what changed:

- a rollout or config change near the alert's start time (`kubectl -n <namespace> rollout history deployment/<release>-api` is a read);
- a dependency: an egress destination, the database pool, Redis, the identity provider;
- load: request rate against the same window last week;
- one route, job kind, tenant or destination against all of them.

Then test them with follow-up queries. `baukit observe query` runs a triage block by id from any runbook directory, so a question the runbook does not ask becomes a block in a scratch directory:

````markdown
<!-- .observe/queries/egress.md -->
```promql triage id=egress-outcomes
sum by (destination, outcome) (rate(egress_requests_total{service="<service>", environment="<environment>", outcome!="success"}[<window>]))
```
````

```sh
baukit observe query --runbooks docs/runbooks --runbooks .observe/queries --template egress-outcomes --set service=api --set environment=production --set window=1h
```

Ids are global across the directories, so pick ids the runbooks do not use. Use only metric names from `docs/platform/telemetry-spec.md` in the Baukit checkout and the product's own metrics.

## 4. Size the blast radius

- Services and environments: from the alert labels and a `sum by (service, environment)` of the same signal.
- Routes or job kinds: `sum by (route)` or `sum by (job_kind)` of the error rate.
- Tenants: never from a metric label, since tenant ids are not labels. Count them from log lines or a read-only SQL query a person runs, and report the count, not the ids.
- Error budget: the burn rate of the SLO the alert belongs to (`baukit:http_requests_5xx:error_budget_burn_rate1h` and its siblings). A burn rate of 14.4 over an hour spends 2% of a 30-day budget.
- Personal data: whether any could have left its store. If yes, the GDPR clock in `docs/incident-response.md` may run; say so in the first line of the report.

## 5. Build the timeline

All times in UTC. One line per event: alert start times from `observe alerts`, the first time each signal crossed its threshold (widen `--window` to find it), rollouts, config changes, and the evidence record that shows each.

## 6. Write the report

Write it to `--out`, outside `docs/` (`baukit check docs` rejects run logs there):

```markdown
# <alert> on <service> in <environment>, <date>

Status: firing | recovered. Personal data at risk: no | unknown | yes (see incident response).

## Summary
<two sentences: what users see and the most likely cause>

## Evidence
<the triage results, each with its block id and verdict>

## Hypotheses
| Cause | Confirmed by | Ruled out by | Verdict |

## Blast radius
<services, environments, routes, tenant count, error budget spent>

## Timeline
<UTC time, event, evidence>

## Ruled out
<cause and the result that ruled it out>

## Proposed actions
<the runbook's Fix steps that apply, as commands for a person, in order>
```

## Verify

- Every hypothesis has a verdict, and each verdict names a query result in `.observe/evidence.ndjson`.
- The report holds no email, token, user id or raw log line that `baukit observe` did not print.
- Nothing in your transcript changed the cluster, the database or Alertmanager.

The `evals/` directory holds a recorded case: an alert, the answers of each service and the planted cause. The nightly `skill-evals` step replays it through `baukit observe` and checks that the output names that cause.
