# <short title>, <date>

Status: draft. Severity: <the product's scale>. Duration: <start> to <end> UTC.

The postmortem is blameless: it describes the system, the decisions and what people knew at the
time, never who was careless. Every number cites its source. Copy no raw log lines, personal data
or tokens; use the redacted `baukit observe` output and counts.

## Summary

<Three sentences: what users saw, for how long, and the cause.>

## Roles

One person each, even if one person held all three. A role nobody held is a finding.

| Role | Person | From | To |
|---|---|---|---|
| Incident commander | | | |
| Operations lead | | | |
| Communications lead | | | |

## Impact

<Users, tenants (a count), requests or jobs that failed, error budget spent, data affected.>

## Legal clocks

<The awareness time, and each clock from [incident response](../incident-response.md) that ran,
with its due and sent dates. Write "none ran" and the reason when no clock started.>

## Timeline

| Time (UTC) | Event | Source |
|---|---|---|
| | | alert, evidence record, commit or message |

## Detection

<How the incident was found, how long after it started, and what would have found it sooner.>

## Contributing causes

<Each condition that had to hold for the incident, with its evidence. Stop at causes a task can
change.>

## What went well

## Where we were lucky

## Follow-up tasks

| Task | Owner | Due | Kind (prevent, detect, mitigate) |
|---|---|---|---|
| | | | |
