# Give coding agents the baukit skills

baukit ships skills for Claude Code and Codex that carry its conventions: how to add an endpoint
that stays owner scoped, how to read a gate failure, how to upgrade. This page installs them into
a product and says which skill fits which task. At the end your agent loads the right skill when
the task comes up.

## Install

From a baukit checkout:

```sh
make install-skills TARGET=../my-product
```

Or call the installer directly from anywhere:

```sh
path/to/baukit/agent-skills/install.sh --target ../my-product [--claude] [--codex] [--copy]
```

Source: `agent-skills/install.sh`. The installer links each skill into `.claude/skills`,
`.agents/skills` or both. Without `--claude` or `--codex` it uses whichever of the two
directories exists in the target. `--copy` copies the files instead of linking, for a product that
does not keep a baukit checkout next to it. It refuses to overwrite a skill directory it did not
create.

Links follow the checkout, so pulling baukit updates the skills. Copies stay at the version you
installed until you run the installer again.

Products from `baukit new` already hold `baukit-plan`, `baukit-orchestrate`, `baukit-review`,
`baukit-fix-review`, `baukit-ship`, `baukit-factory`, `baukit-correct`, `baukit-docs`,
`baukit-alert-triage`, `baukit-log-analysis`, `baukit-metrics-analysis`, `baukit-postmortem` and
`baukit-simulation` in both `.claude/skills` and `.agents/skills`. The CLI copies them byte for byte from `agent-skills/skills/`, without the `evals/` cases baukit replays,
as template-owned files, so `baukit check template-files` flags a local edit and an upgrade brings
the new version. The installer keeps a rendered skill that matches the checkout and links the
rest. When a rendered skill differs from the checkout, it stops without changing anything;
re-render the product as [upgrading.md](upgrading.md) describes to bring the skills to the new version.

## Pick a skill

| Skill | Use it when |
| --- | --- |
| `baukit-new-product` | Creating a product with `baukit new`. |
| `baukit-upgrade` | Moving a product to a newer release train. |
| `baukit-add-endpoint` | Adding or changing a backend route, DTO or OpenAPI contract. |
| `baukit-add-integration` | Adding an external provider, OAuth connection, webhook or import worker. |
| `baukit-offline-sync` | Building outboxes, cursors, tombstones or multi-client sync. |
| `baukit-mirrored-domain-logic` | The same domain rule must run in Rust and TypeScript. |
| `baukit-localization` | Adding locales or fixing locale fallback. |
| `baukit-accessibility` | Building or reviewing accessible web and native screens. |
| `baukit-observability` | Wiring dashboards, alerts, recording rules or new metrics. |
| `baukit-quality-gates` | Choosing a quality profile or reading a gate failure. |
| `baukit-code-conformance` | `baukit check`, clippy or eslint fails and the code needs a fix, not a suppression. |
| `baukit-threat-model` | Starting a product or adding a route group, integration, webhook or data class. |
| `baukit-docs` | Cleaning up a product's `docs/` or fixing a `baukit check docs` failure. |
| `baukit-model` | A protocol spans transactions, processes or devices and needs a TLA+ model. |
| `baukit-security-testing` | A threat-model row needs a test: fuzz, proptest, cross-tenant, SSRF or limits. |
| `baukit-critical-proofs` | Money, authorization, idempotency, parser or erasure code may need a proof, or `baukit check proofs` fails. |
| `baukit-correct` | The same correction keeps coming back and should become a check, type, test or agent rule. |
| `baukit-plan` | Turning a goal into a plan with tasks, owned files and acceptance commands. |
| `baukit-orchestrate` | Running a plan with parallel agents and checking every hand-back. |
| `baukit-review` | Reviewing a repo or a diff into findings with evidence and acceptance commands. |
| `baukit-fix-review` | Fixing the findings of a review doc and proving each fix. |
| `baukit-ship` | Gating, opening the PR, merging and releasing a finished plan, then cleaning up. |
| `baukit-factory` | Taking a goal from plan to shipped change with two human checkpoints. |
| `baukit-alert-triage` | An alert fires and needs hypotheses, evidence, blast radius and a report, without changing state. |
| `baukit-log-analysis` | The errors behind an alert need LogQL queries, `trace_id` correlation into Tempo and redaction. |
| `baukit-metrics-analysis` | A metric needs a RED or USE breakdown, a burn rate or a comparison with last week. |
| `baukit-postmortem` | An incident is over and needs a blameless postmortem with roles, timeline and legal clocks. |
| `baukit-model-based-testing` | A stateful component needs random call sequences compared against a reference model. |
| `baukit-simulation` | A service needs seeded simulations with crashes and clock jumps, or a failing seed needs a replay. |
| `baukit-flags` | Adding a feature flag, flipping a kill switch or deleting a flag at expiry. |
| `qa` | Auditing a running app through its UI before a release. |

Each skill is `agent-skills/skills/<name>/SKILL.md`. Its front matter `description` is what the
agent matches against the task, so a precise description matters more than a long body.

## Software factory

`/baukit-factory <goal>` chains six of these skills and stops twice for you. Each step writes a
`factory:` line to the plan's Log, so running the same command again resumes after the last
finished step.

```text
baukit-plan --> checkpoint 1 --> baukit-orchestrate --> baukit-review <-> baukit-fix-review --> checkpoint 2 --> baukit-ship
                (decisions)                                                                   (merge, release)
```

1. `baukit-plan` writes `docs/plans/<slug>.md` with decisions, tasks, owned files, acceptance
   commands and waves.
2. At checkpoint 1 you see the decisions with their defaults, every **ask** decision and the
   waves. Approve them or change them; the plan records your answer.
3. `baukit-orchestrate` hands the tasks to agents in worktrees, reruns each acceptance command
   and reads each diff before it marks a task done.
4. `baukit-review diff <base>` reviews the branch, and `baukit-fix-review` fixes findings of
   medium severity and above. They repeat for at most `--review-rounds` rounds, default 2.
5. At checkpoint 2 you see the branch, the gate result and every open finding, and decide
   whether `--merge` and `--release` apply.
6. `baukit-ship` runs the full gate, deletes the finished plan, opens the pull request and, with
   your approval, merges and releases.

`--checkpoints none` skips both stops. Use it only where you accept merges nobody reviewed; an
**ask** decision without an answer still stops the run. When the same correction comes back twice,
run `/baukit-correct` to turn it into a check, a type, a test or an agent rule.
[ADR 0036](../adr/0036-agent-workflow-and-human-checkpoints.md) records why the factory works
this way and what checks it.

## Agent rules in CLAUDE.md

Skills load on demand. The rules that always apply live in a managed block at the end of the
product's `CLAUDE.md`, copied from `lint/agent-rules.md`. `AGENTS.md` is a symlink to
`CLAUDE.md`, so Codex reads the same text. `baukit check agent-docs` fails when the block
drifts, and `baukit check agent-docs --fix` rewrites it.

## Add a skill

Create `agent-skills/skills/<name>/SKILL.md` with `name` and `description` front matter, and add
a row to the table in `agent-skills/README.md`. Keep each skill to one task, and point at code
and docs in the repo instead of copying them.

## Reference

- [`agent-skills/README.md`](../../agent-skills/README.md)
- [`lint/agent-rules.md`](../../lint/agent-rules.md)
- [The baukit CLI](cli.md#baukit-check)
- [ADR 0013: code rules enforced by baukit check](../adr/0013-code-rules-enforced-by-baukit-check.md)
