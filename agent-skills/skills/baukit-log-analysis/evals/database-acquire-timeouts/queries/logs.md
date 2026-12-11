# Log follow-up queries

```logql triage id=top-errors
sum by (msg) (count_over_time({service="<service>", environment="<environment>", level="error"} | logfmt [<window>]))
```

```logql triage id=error-lines
{service="<service>", environment="<environment>", level="error"} |~ "pool timed out|statement_timeout"
```
