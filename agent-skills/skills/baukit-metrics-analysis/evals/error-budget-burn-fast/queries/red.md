# RED and USE follow-up queries

```promql triage id=errors-by-route
sum by (route, status) (rate(http_requests_total{service="<service>", environment="<environment>", status=~"5.."}[<window>]))
```

```promql triage id=errors-by-route-last-week
sum by (route, status) (rate(http_requests_total{service="<service>", environment="<environment>", status=~"5.."}[<window>] offset 1w))
```
