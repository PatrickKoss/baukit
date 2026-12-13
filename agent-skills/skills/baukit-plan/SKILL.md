---
name: baukit-plan
description: Research a goal with read-only agents and write an executable plan to docs/plans/<slug>.md, with workstreams, decisions, tasks that own files and acceptance commands, a verification table and waves. Use when a goal is larger than one commit, before baukit-orchestrate, or as the first step of baukit-factory.
---

# Write a plan an orchestrator can run

A plan here is a working document that agents execute. Every task ends in a file or a check that a command
proves, and every decision has a default, so work can start without another meeting.

## Arguments

Read them from `$ARGUMENTS` (Claude Code passes the text after `/baukit-plan`; in Codex, take them from the
request).

| Argument | Default | Meaning |
|---|---|---|
| `<goal or input docs>` | required | The goal in words, or paths to issues, review docs or notes to plan from. |
| `--research-agents N` | `6` | Read-only research agents to fan out. `0` researches inline. |
| `--model NAME` | `opus` | Model for the research agents. |
| `--effort LEVEL` | `low` | Reasoning effort for the research agents. |
| `--slug SLUG` | from the goal | File name under `docs/plans/`. Lowercase words joined by `-`. |

## Steps

### 1. Pin the base

1. Record `git rev-parse HEAD` and the branch. The plan's status line names both. Every later diff and
   review runs against this sha.
2. Read the repo's `CLAUDE.md` (or `AGENTS.md`), its CI workflow under `.github/workflows/`, and its gate:
   `scripts/ci-gate.sh` in baukit, `scripts/quality-gate.sh` in a product with the strict profile, otherwise
   the commands `.github/workflows/ci.yml` runs and the `make` targets `CLAUDE.md` names. Write down the
   gate's step or target names. Acceptance commands in the plan use these steps, not invented ones.
3. If `docs/plans/<slug>.md` already exists, this is a resume: read its Log and continue from the last entry.

### 2. Research

1. Split the goal into narrow, independent questions. One question per agent, never "look at everything".
2. Write each agent a brief from [research-brief.md](research-brief.md): the question, the files to start
   from, what you already ruled out, and the answer format (claims with `path:line` and a command).
3. Start the agents read-only and in parallel. In Claude Code use the Agent tool with the Explore or a
   read-only agent type and the model and effort from the arguments. Without subagents, answer the questions
   yourself one after the other.
4. An agent's answer is a claim. Before a claim goes into the plan, open the cited file at the cited line, or
   run the cited command, and confirm it. Drop or correct claims that do not hold, and note in the Log what
   you checked.

### 3. Write the plan

Copy [plan-template.md](plan-template.md) to `docs/plans/<slug>.md` and fill every section. The template is
the skeleton; keep its section order so `baukit-orchestrate`, `baukit-review` and `baukit-ship` find what they
need.

- Issue and end date: `baukit check docs` fails on an open plan without an `Issue:` link, or whose `End:` date is
  missing, past or more than 60 days away. File the issue with `gh issue create` if none exists, after the user
  agrees. Split a plan that needs longer.
- Workstreams: one row each, ending in an enforceable artifact (a test, a rule, a gate step, a generated file),
  never "improve X".
- Decisions: an ID, the decision, a default and the reason. Mark a decision **ask** only when no default is
  sensible (cost, licensing, public wording, anything irreversible). A decision an experiment can settle (a
  benchmark, a prototype, a spike against the real dependency) gets a prototype task in wave 1 with the
  experiment as its acceptance command, not an **ask** marker. (This rule and the wave-1 rule below are
  adapted from `figure-it-out` and `attack-the-premise` in pstack, cursor/plugins, MIT.)
- Tasks: an ID per task (`<WS>-<n>`), the files it owns, the steps, and an acceptance command that exits 0
  only when the task is done. Two tasks in the same wave never own the same file.
- Verification: when to run which check, from the repo's gate (per task, per merge, before release).
- Order and releases: waves with disjoint ownership, and the release each task lands in. Wave 1 holds the
  riskiest unknown, the task whose failure would change the rest of the plan, so it fails while the plan is
  still cheap to change.
- Progress, open questions and a dated Log. The Log gets one line per research claim you verified.

Keep private details out if the repo is public: no private repo names, hosts, customer data or local paths.

### 4. Ask only what has no default

List the **ask** decisions and put them to the user in one round. Ask the user and wait; in Claude Code use
AskUserQuestion. Write each answer into the decision row with the date and into Open questions. Leave the
plan's status at `draft` until every **ask** has an answer, then set it to `accepted`.

### 5. Hand off

Report the plan path, the base sha, the waves and any decision the user changed. The next step is
`baukit-orchestrate docs/plans/<slug>.md`.

## Rules

- Do not edit code in this skill. Research agents are read-only.
- A plan without an acceptance command per task is not finished.
- `baukit check docs` fails on a finished plan left in `docs/plans/` in a product; `baukit-ship` deletes it. Code
  and scripts never read a file in `docs/plans/`, because the file goes.
