---
name: baukit-factory
description: Take a goal from plan to shipped change. Chains baukit-plan, a human checkpoint on the decisions, baukit-orchestrate, baukit-review of the diff, baukit-fix-review rounds, a human checkpoint on merge and release, and baukit-ship, writing every step to the plan's Log so a stopped run resumes. Use when a goal should go end to end through the factory, or to resume a stopped factory run.
---

# Run the factory

The factory is the other six skills in a fixed order, with two points where a person decides. Each step logs
to the plan, so you can stop at any point and start again with the same command.

## Arguments

Read them from `$ARGUMENTS` (Claude Code passes the text after `/baukit-factory`; in Codex, take them from the
request).

| Argument | Default | Meaning |
|---|---|---|
| `<goal>` | required | The goal or input docs, as for `baukit-plan`. Or a path to an existing plan to resume. |
| `--checkpoints all\|none` | `all` | `all` stops for the user twice. `none` skips both; use it only for private repos where you accept unreviewed merges. |
| `--review-rounds N` | `2` | Review and fix rounds at most. |
| `--merge` | off | Passed to `baukit-ship`. |
| `--release patch\|minor` | off | Passed to `baukit-ship`. |
| orchestrate arguments | as in `baukit-orchestrate` | `--model`, `--effort`, `--max-agents`, `--branch`, `--state-dir`, passed to plan, orchestrate, review and fix-review. |

## Resume

If `<goal>` is a plan path, or `docs/plans/<slug>.md` exists for the goal, read its Log. The last line that
starts with `factory:` names the last finished step. Continue with the step after it. Never redo a finished
step unless the user asks.

## Steps

Each step ends with a Log line in the plan: `- factory: <step> done, <date>, <one-line result>`.

1. **Plan.** Follow the `baukit-plan` skill with the goal. Log `factory: plan`.
2. **Checkpoint 1: decisions.** With `--checkpoints all`, show the user the short version, the decisions
   table with defaults, every **ask** decision and the waves. Ask the user to approve or change them and
   wait; in Claude Code use AskUserQuestion. Write changes into the plan and log
   `factory: checkpoint-decisions approved by the user`. With `none`, log
   `factory: checkpoint-decisions skipped (--checkpoints none)`. An **ask** decision without an answer still
   stops the run, even with `none`.
3. **Orchestrate.** Follow `baukit-orchestrate` with the plan. Log `factory: orchestrate` with the branch head.
4. **Review.** Follow `baukit-review diff <base sha>`, where the base is the plan's status-line sha. Log
   `factory: review-<round>` with the review doc path and counts by severity.
5. **Fix.** If the review has open findings of severity medium or higher, follow `baukit-fix-review` on its
   doc. Log `factory: fix-<round>`. Then review again (step 4) until no finding of medium or higher is open
   or `--review-rounds` is reached. Low findings stay in the review doc for the user to see. On the round
   limit, log the findings that are still open; checkpoint 2 shows them.
6. **Checkpoint 2: merge and release.** With `--checkpoints all`, show the user the branch, the gate result,
   the review counts, every open finding, and what `--merge` and `--release` would do. Ask the user and wait.
   They can approve, change the flags, or stop. Log the answer. With `none`, log the skip.
7. **Ship.** Follow `baukit-ship` with the plan, the review docs and the approved flags. It deletes the plan,
   so its last Log lines live in the copy in the state dir. Report what `baukit-ship` reports.

## Rules

- The checkpoints are the point of the factory: a person sees the decisions before code is written and the
  result before it merges. Do not merge, release or push a tag past a checkpoint the user has not answered.
- Each skill's own rules hold inside its step. The factory adds order, logging and checkpoints only.
- If a step fails (a red gate, an agent that cannot finish, a denied command), log it, stop, and report. The
  next run resumes from there.
