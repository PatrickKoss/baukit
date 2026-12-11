---
name: baukit-orchestrate
description: Run a plan from docs/plans/ with parallel implementer agents in their own worktrees, verify every hand-back yourself, send weak work back, and merge verified work into an integration branch. Use when a plan or review doc from baukit-plan or baukit-review is accepted and ready to implement, or to resume a stopped run.
---

# Orchestrate a plan

You are the orchestrator. Implementers write code; you plan waves, write briefs, verify and merge. You do not
trust a hand-back until your own commands agree with it.

## Arguments

Read them from `$ARGUMENTS` (Claude Code passes the text after `/baukit-orchestrate`; in Codex, take them from
the request).

| Argument | Default | Meaning |
|---|---|---|
| `<plan>` | required | Path to the plan or review doc, such as `docs/plans/<slug>.md`. |
| `--model NAME` | `opus` | Model for implementer agents. |
| `--effort LEVEL` | `low` | Reasoning effort for implementer agents. |
| `--max-agents N` | `8` | Implementers running at once. Use fewer when the repo's CLAUDE.md or the host load asks for it. |
| `--branch NAME` | `task/<slug>` | Integration branch, cut from the plan's base sha. |
| `--state-dir DIR` | `~/.cache/<repo>-orchestrator/<slug>` | Briefs, reports and a copy of the plan. Outside the repo. |

## Setup

1. Read the plan, the repo's `CLAUDE.md` and its gate. If the plan has a Progress section, this is a resume:
   read Progress and the Log, check which agents still have worktrees and reports, and continue from there.
2. Otherwise write Progress: orchestrator, model, effort, max agents, branch, state dir, and a wave table.
3. Waves: group tasks so that no two agents in a wave own the same file. Shared files (changelogs, snapshots,
   module registries, the plan itself) belong to you; agents add only the lines their task needs.
4. Create the integration branch from the base sha, one worktree per integration branch and one per agent:
   `git worktree add <repo>-worktrees/<slug>-<agent> -b task/<slug>-<agent> <branch>`.
5. In the state dir write `briefs/common.md` from [brief-common.md](brief-common.md), one
   `briefs/<agent>.md` per agent from [brief-template.md](brief-template.md), and copy the plan to
   `plan.md` so you can diff it against later user edits.

## Run a wave

1. Start up to `--max-agents` implementers. Each gets one line: "Read `<state-dir>/briefs/<agent>.md` and
   follow it." In Claude Code use the Agent tool with the model and effort from the arguments; elsewhere
   start one agent session per brief. Mark their tasks `[~] (<agent>)` in the plan.
2. While they work, do not edit their worktrees. Answer questions by updating the brief and telling the agent.
3. Heavy work (full gate, Docker tests, clusters, device runs) follows the machine's slot or lock protocol if
   the repo's CLAUDE.md defines one. Otherwise run at most one heavy job at a time.

## Verify a hand-back

Subagent output is a claim, not a result. For every report (its shape is the
last section of [brief-common.md](brief-common.md)):

1. Read the full diff: `git -C <worktree> diff <branch>...HEAD`. Every changed path must be in the brief's
   owned files or named in the report as a minimal outside change.
2. Go through [shortcut-checklist.md](shortcut-checklist.md) line by line against the diff.
3. Rerun every acceptance command in the agent's worktree yourself and compare exit codes with the report.
4. If a new rule or test claims to fail without the change, revert the change, run it, see it fail, restore.
5. Weak work goes back: write the reasons as a numbered list (file, line, what is wrong, what done looks like)
   and send it to the same agent. Do not fix it yourself unless it is a one-line merge conflict. Add a Log line
   `Sent back: <agent>, <task>, <reasons in one line>`; `baukit-correct` reads these.
6. When two hand-backs of a task fail the same acceptance command and the attempts share an assumption (about
   an API, the environment, a tool's behavior), stop sending it back. Write the assumption into the Log, test it
   directly with a command of its own, and write the brief for the third attempt from that result. (Adapted
   from pstack, cursor/plugins, MIT.)
7. Only after your own checks pass: merge the agent branch into the integration branch, mark the tasks `[x]`
   and add one Log line per verified hand-back: date, agent, tasks, commit sha, the commands you reran.

## Tiered verification

| When | Run |
|---|---|
| Each hand-back | the task's acceptance commands and the gate steps its paths map to |
| Each merge into the integration branch | workspace checks for the touched workspaces (fmt, lint, unit tests) |
| Docker-gated tests | only for crates or packages whose own source changed, under the repo's lock if it has one |
| Before the PR | one full gate on the integration branch head |

In baukit, `scripts/ci-gate.sh --affected <base> --plan` prints the steps a change maps to and
`scripts/ci-gate.sh --step NAME` runs one. In a product, use the steps of its gate script or CI workflow.

## Clean up

- Remove an agent's worktree only after its final hand-back is verified and merged. Never remove it while the
  agent still runs or waits on its own background work.
- Remove build output with the worktree: `git worktree remove <path>`, then `git worktree prune`, then delete
  the branch once merged.
- Keep the state dir until `baukit-ship` finishes; it deletes it.

## Finish

When every task is `[x]` or `[-]` (with the reason in the Log), run the full gate once on the integration
branch, log the result, and report: branch, head sha, tasks done, tasks dropped, and gate result. The next
step is `baukit-review diff <base>` or `baukit-ship`.
