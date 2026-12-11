---
name: baukit-postmortem
description: Write a blameless postmortem for a Baukit incident from the triage report, the `baukit observe` evidence log and the alert history, with the incident roles, a UTC timeline, contributing causes, the legal clocks and follow-up tasks with owners. Use when an incident is over, when someone asks for a postmortem, incident review or retrospective, or when the incident-response runbook's two-week review is due.
---

# Write a blameless postmortem

The output is one markdown file a team can read in ten minutes: what happened, how it was found and fixed, why the system allowed it, and what changes so it does not recur. Blameless means it describes decisions and the information people had at the time, never who was careless.

## Arguments

Read them from `$ARGUMENTS` (Claude Code passes the text after `/baukit-postmortem`; in Codex, take them from the request).

| Argument | Default | Meaning |
|---|---|---|
| incident | none | The alert name and date, or the path of a triage report from `baukit-alert-triage`. |
| `--evidence FILE` | `.observe/evidence.ndjson` | The evidence log of the incident. |
| `--out FILE` | `docs/incidents/<date>-<slug>.md` | Where the postmortem goes. A generated product has `docs/incidents/README.md`, an index that lists each postmortem, and `docs/incidents/postmortem-template.md` with the sections of step 4. Add the new file to the index so `baukit check docs` reaches it. Without the index, create it and link it from `docs/README.md`. |

## 1. Collect the facts

- The triage report, if `baukit-alert-triage` wrote one.
- `.observe/evidence.ndjson`: every query, its time range and the first lines of its redacted result.
- `baukit observe alerts` while the alerts still show, and the alert start and end times from Alertmanager or Grafana.
- Rollout history (`kubectl -n <namespace> rollout history deployment/<release>-api`), merged pull requests and config changes near the start.
- The incident log from `docs/incident-response.md`, if a security or privacy clock ran.

Fill gaps with follow-up `baukit observe query` runs, never with guesses. Write "unknown" where nothing can tell.

## 2. Name the roles

The incident roles from the Google SRE workbook, one person each, even if one person held all three:

| Role | Owns |
|---|---|
| Incident commander | the decisions, the priorities and the call to declare the incident over |
| Operations lead | the changes to the system: rollback, scaling, the fix |
| Communications lead | updates to users, support and, when a clock runs, the reports in `docs/incident-response.md` |

Name the roles as people held them, with handover times. A role nobody held is a finding.

## 3. Check the legal clocks

Read `docs/incident-response.md` in the product (the Baukit copy is in its repository). If personal data may have left its store, or a vulnerability was exploited, the CRA, GDPR and BSIG clocks started at awareness. Record the awareness time and each report's due and sent dates. A missed date goes in the postmortem with its reason, not around it.

## 4. Write it

```markdown
# <short title>, <date>

Status: draft | reviewed. Severity: <the product's scale>. Duration: <start> to <end> UTC.

## Summary
<three sentences: what users saw, for how long, and the cause>

## Roles
| Role | Person | From | To |

## Impact
<users, tenants (a count), requests or jobs failed, error budget spent, data affected>

## Legal clocks
<awareness time; each running clock with due and sent dates, or "none ran" with the reason>

## Timeline
<UTC time, event, source (alert, evidence record, commit, message)>

## Detection
<how it was found, how long after it started, what would have found it sooner>

## Contributing causes
<each condition that had to hold for the incident, and the evidence for it>

## What went well
## Where we were lucky

## Follow-up tasks
| Task | Owner | Due | Kind (prevent, detect, mitigate) |
```

Rules for the text:

- Write about the system and the decisions: "the deploy ran without a canary because the chart default was off", not "X forgot the canary".
- More than one contributing cause is normal. Stop at causes a task can change.
- Every number cites its source. Every follow-up task has one owner and a date.
- Copy no raw log lines, personal data or tokens; use the redacted `baukit observe` output and counts.
- A missing alert or a runbook that misled is a follow-up task: name the alert rule or runbook file.

## 5. Close the loop

- A runbook that missed a step: add the step or a triage block, then run `baukit check runbooks`.
- A threat the incident exposed: add it to `docs/threat-model.md` with the `baukit-threat-model` skill.
- A signal that would have fired sooner: add the alert with its runbook.

## Verify

- Every role has a name, and every timeline line has a source.
- The legal clocks section is filled, even if no clock ran.
- `baukit check docs` passes after the postmortem and its index link land.

The `evals/` directory holds a recorded case: the alert history and metrics of an incident whose cause is a retry storm that came first. The nightly `skill-evals` step replays it through `baukit observe`.
