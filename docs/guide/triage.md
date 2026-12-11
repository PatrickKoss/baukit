# Alert triage

Every baukit alert links a runbook, and every runbook starts its `## First checks` with at least
one `triage` block: the query a person runs first for that alert. `baukit observe` runs those
blocks against Prometheus and Loki, fills them from the alert's labels and redacts the results, so
a person and an agent start from the same evidence.

## Triage a firing alert

1. Read the runbook: `baukit observe runbook BaukitEgressCircuitOpen`.
2. Run its triage blocks for the firing alert: `baukit observe triage --alert BaukitEgressCircuitOpen`.
   With an Alertmanager webhook body, `baukit observe triage --payload body.json` does the same for
   each alert in it.
3. Read each result against its `expect`. `met` means the alert's own signal still holds; `not met`
   means it recovered or the alert fired on stale data.
4. Go on with the untagged blocks and shell commands of the runbook, then its `## Fix` list.

`baukit observe` only reads. Silences, restarts and rollbacks stay with a person. The commands and
flags are in [the CLI reference](cli.md#baukit-observe).

## Reach the platform stack

On a baukit platform cluster, `make observe-forward` port-forwards Prometheus, Alertmanager, Loki,
Tempo and Grafana to localhost and prints the environment `baukit observe` reads:

```sh
make observe-forward
export BAUKIT_PROMETHEUS_URL=http://127.0.0.1:9090
export BAUKIT_ALERTMANAGER_URL=http://127.0.0.1:9093
export BAUKIT_LOKI_URL=http://127.0.0.1:3100
export BAUKIT_TEMPO_URL=http://127.0.0.1:3200
export GRAFANA_URL=http://127.0.0.1:3000
export GRAFANA_SERVICE_ACCOUNT_TOKEN_FILE=~/.local/state/baukit-observe/grafana-token
```

It keeps the forwards open until you stop it. `--free-ports` picks unused ports, and `--env-file
PATH` writes the lines to a file. Run it with a kubeconfig that can read Secrets in
`observability`.

Grafana access goes through the service account `baukit-agent` with the Viewer role. It reads
dashboards and queries the datasources, and Grafana answers 403 to any write. The script creates the
account and its token on first use and keeps the token in Secret `observability/grafana-agent-viewer`.
Grafana keeps its database on an emptyDir, so after a Grafana restart the script mints a new token.
`platform-up.sh up` provisions it too. The token reaches you only as a 0600 file; the script never
prints it.

`baukit observe` is the default route for agents: it redacts every result. An agent that needs
Grafana's own queries, such as a dashboard panel, may use [mcp-grafana](https://github.com/grafana/mcp-grafana)
as an optional route. `deploy/tools.toml` pins it, and `scripts/install-deploy-tools.sh --only
mcp-grafana` installs it into `.tools/bin`. Start it with writes off and the Viewer token:

```sh
GRAFANA_URL=http://127.0.0.1:3000 \
GRAFANA_SERVICE_ACCOUNT_TOKEN_FILE=~/.local/state/baukit-observe/grafana-token \
  .tools/bin/mcp-grafana --disable-write
```

mcp-grafana does not redact, so log lines it returns can carry personal data, and it cannot query
Alertmanager. Use it only where `baukit observe` has no command for the question.

## Write a triage block

A triage block is a fenced `promql` or `logql` block whose info string carries `triage` and an id:

````markdown
```promql triage id=circuit-state expect="== 2"
max by (destination) (egress_circuit_state{service="<service>", environment="<environment>"})
```
````

- Build it from the alert's own expression: the same metric, matchers and window, without the
  threshold. The threshold goes into `expect`, written as an operator and a number (`> 0.1`,
  `== 0`, `< 7`). Leave `expect` out when the result is a list to read rather than a number to
  compare.
- Use only the placeholders `<service>`, `<environment>`, `<namespace>` and `<window>`. Triage fills
  the first three from the alert's labels and `<window>` from `--window`. Use a placeholder only
  when the alert carries that label: a block with an unfilled placeholder is skipped. Platform
  alerts that group by `node` or `rule_name` keep their matchers literal.
- Give each block an id that is unique within the runbook and names what it shows, such as
  `oldest-job-age`.
- A `logql` block needs a stream selector. Prefer a log query that shows the error lines over a
  metric query that only counts them.

## Checks

`baukit check runbooks` reads every alert rule and runbook offline. It reports an alert without a
runbook, a runbook without the five sections (`Meaning`, `Impact`, `First checks`, `Fix`,
`Escalation`) or without a triage block, a placeholder outside the allowed list, an unbalanced
query and an `expect` it cannot read. Its findings are notes in this release.

The `runbook-queries` gate step starts the Prometheus and Loki images pinned in
`deploy/tools.toml` and sends every triage block, with stand-in values for the placeholders,
through their `format_query` APIs. A block either server cannot parse fails the step:

```sh
scripts/ci-gate.sh --step runbook-queries
scripts/runbook-queries.sh docs/runbooks/app
```

The gate runs the step when a runbook, an alert rule or the step's own scripts change, and the
nightly run always runs it.
