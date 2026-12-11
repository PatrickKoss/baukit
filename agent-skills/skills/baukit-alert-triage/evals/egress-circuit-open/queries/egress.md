# Egress follow-up queries

```promql triage id=egress-outcomes
sum by (destination, outcome) (rate(egress_requests_total{service="<service>", environment="<environment>", outcome!="success"}[<window>]))
```
