# Give coding agents the baukit skills

baukit ships skills for Claude Code and Codex that carry its conventions: how to add an endpoint
that stays owner scoped, how to read a gate failure, how to upgrade. `baukit new` renders them into
the product. This page says which product gets which skill, how to add them to an older product and
which skill fits which task.

## What a product gets

`baukit new` writes the skills into `.claude/skills` for Claude Code and `.agents/skills` for Codex,
chosen by the product's capabilities:

| Product | Skills |
| --- | --- |
| Every product | All skills below except the ones in the next rows |
| With `--web` or `--mobile` | `baukit-accessibility`, `baukit-localization`, `baukit-mirrored-domain-logic` and `qa` |
| With `--mobile` | `baukit-offline-sync` |
| None | `baukit-new-product`, which you need before the product exists |

They are copies of `agent-skills/skills/` without the `evals/` cases that baukit replays. The template
owns them, so `baukit check template-files` fails on a local edit and [an upgrade](upgrading.md) brings
the new version. Change a skill in baukit, not in the product. A skill of your own goes next to them
under another name.

A skill writes `<baukit>` for the baukit checkout of the product's version. The managed block in
`CLAUDE.md` says where that checkout is.

`baukit check agent-docs` fails when `CLAUDE.md` names a skill that one of the two folders lacks, and
on a skill that is a link out of the repository. Another checkout and CI do not have the target of
such a link.

## Install by hand

The installer is for a repository that `baukit new` did not render, and for a skill the product's
capabilities leave out. From a baukit checkout:

```sh
make install-skills TARGET=../my-product
```

Or call it from anywhere:

```sh
path/to/baukit/agent-skills/install.sh --target ../my-product --copy [--claude] [--codex]
```

Without `--claude` or `--codex` it uses whichever of `.claude` and `.agents` exists in the target.
`--copy` writes files you can commit. Without it the installer links to the checkout, which is for
trying a skill on your machine only. It keeps a rendered skill that matches the checkout, refuses to
overwrite a skill directory it did not create, and stops without a change when a rendered skill
differs from the checkout. Re-render the product as [upgrading.md](upgrading.md) describes then.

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

## Measure what a skill changes

`agent-skills/tasks/<skill>/task.json` holds one small task per skill: a prompt that does not name the
skill, a problem to plant in a rendered product, checks, and a reference solution. Three kinds of
check carry most tasks: a command must pass and must fail again once the bug is back, a file must hold
or lack some text, and the answer must name the cause.

`scripts/skill_tasks.py` gives each task to an agent with the skill in the product and again without
it, and reports the pass rate of both. Build the CLI first, because the runner renders the products
with `cli/target/debug/baukit`:

```sh
cargo build --manifest-path cli/Cargo.toml --bin baukit
python3 scripts/skill_tasks.py verify
```

`verify` starts no agent. It proves every task: the checks fail on the untouched product and pass on
the reference solution. Run it after you change a task, a skill or a template file that a task plants
its problem in. `--only baukit-docs,baukit-plan` limits it.

A real run starts agents and costs money. Run it before a release that changes a skill, or when you
doubt that a skill helps:

```sh
python3 scripts/skill_tasks.py run --agent claude --agent codex --only baukit-add-endpoint
python3 scripts/skill_tasks.py run --agent claude --agent codex --only baukit-add-endpoint --start
python3 scripts/skill_tasks.py report
```

The first command prints how many sessions it would start. `--start` runs them, three per agent and
side unless `--runs` says otherwise. A session that already has a result is not repeated, so the same
command continues after an interruption. The products, answers and `results.jsonl` are in
`~/.cache/baukit/skill-tasks`; `--out` names another folder. Use a new folder after you change a skill.

- The agents run commands without asking, in a copy of a rendered product. Codex keeps its
  `workspace-write` sandbox. Claude Code has none, so run it in a container or on a machine that holds
  no other work.
- `claude` loads project settings only, so your own skills and rules stay out of the result. Codex
  also reads `~/.codex`. Move your own skills away for the run, or both sides have them.
- `--agent NAME=COMMAND` measures another agent or model. The command holds `{prompt}`, and its output
  is the answer, for example `--agent 'small=claude --model haiku -p {prompt} --allowedTools Bash'`.

With three runs per side, one more pass is chance. Trust a difference that stays with more `--runs`.

## Add a skill

Create `agent-skills/skills/<name>/SKILL.md` with `name` and `description` front matter, and add
a row to the table in `agent-skills/README.md`. Keep each skill to one task, and point at code
and docs in the repo instead of copying them. Write `<baukit>/` before a path in baukit, because a
product does not have that file. Add the skill to a list in `cli/src/generate/skills.rs`, so products
receive it, and a task under `agent-skills/tasks/`. `python3 scripts/skill_tasks.py verify --only <name>`
proves the task.

## Reference

- [`agent-skills/README.md`](../../agent-skills/README.md)
- [`lint/agent-rules.md`](../../lint/agent-rules.md)
- [The baukit CLI](cli.md#baukit-check)
- [ADR 0013: code rules enforced by baukit check](../adr/0013-code-rules-enforced-by-baukit-check.md)
