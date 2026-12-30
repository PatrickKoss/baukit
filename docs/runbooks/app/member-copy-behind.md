# BaukitMemberCopyBehind

## Meaning

The product keeps a copy of who may use it in which hub organization. An event of the hub stores a
request, and the job `platform.members.read` asks the hub. The oldest request has waited for more than an
hour. Normally a request waits less than a second.

## Impact

The product decides with the last answer it has. Somebody who lost a seat or left an organization can
still use the product there, and somebody new cannot. A product that refuses while `read_pending` is
true locks out the people with an open request.

## First checks

What the reads end with. `hub_unavailable` and `refused` point at the hub, `budget_spent` at the
product's own limit, `too_many_members` at one large organization, `failed` at the database:

```promql triage id=member-reads expect="> 0"
sum by (outcome) (increase(platform_member_reads_total{service="<service>", environment="<environment>"}[<window>]))
```

The organizations that wait, the oldest first. The query leaves the people out on purpose:

```sql
SELECT organization_id, count(*) AS requests, min(asked_time) AS oldest
FROM platform_member_requests GROUP BY organization_id ORDER BY oldest LIMIT 20;
```

Their jobs:

```sql
SELECT payload, status, attempts, run_after, last_error
FROM job_outbox WHERE job_type = 'platform.members.read' ORDER BY updated_at DESC LIMIT 20;
```

## Fix

- `hub_unavailable`: the hub does not answer or asked the product to wait. Nothing is lost. The jobs
  continue when it answers again.
- `refused`: the log line `cause of a job error` has the status and the code. A 401 means the service token is
  wrong. A 403 means the hub has the product turned off.
- `budget_spent` for hours: `calls_per_minute` is too low for the number of changes. Compare it with what the
  hub allows, and leave room for tickets and credits.
- `too_many_members`: the log line `an organization has more members than the copy may list` names the
  organization and the limit. A listing takes one lock per person, so raise `max_locks_per_transaction` of
  PostgreSQL first, which needs a restart, and then `max_members` in the product. The copy tries such an
  organization once an hour, so the alert can take an hour and the next sweep to end. Events of single
  people still take effect meanwhile.
- `failed`: follow the database alerts of the same service.
- No reads at all: the worker does not run. Follow
  [BaukitWorkerQueueOldestAgeHigh](worker-queue-oldest-age-high.md).

The sweep starts a new job every five minutes for requests whose job gave up, except for an organization
that was too large within the last hour. So no job needs a manual restart. Do not delete rows of `platform_member_requests`: the change they stand for is then lost until the
next daily listing.

## Escalation

Product team. Include the team of the hub for `refused` and a long `hub_unavailable`.
