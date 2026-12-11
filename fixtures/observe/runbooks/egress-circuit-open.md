# BaukitEgressCircuitOpen

## Meaning

The circuit breaker for one destination has reported open for 5 minutes.

## Impact

Calls to the destination fail at once with `circuit_open`.

## First checks

```promql triage id=circuit-transitions expect="> 1"
sum by (to) (increase(egress_circuit_transitions_total{service="<service>", environment="<environment>"}[<window>]))
```

```logql triage id=egress-errors
{service="<service>", environment="<environment>"} |= "error"
```

```sql triage id=outbox-depth
SELECT count(*) FROM jobs;
```

## Fix

Wait for the destination.

## Escalation

Product team.
