---
name: baukit-fix-review
description: Fix the findings of a review doc from baukit-review. Reruns each finding's evidence command, drops the ones that no longer reproduce, hands the rest to baukit-orchestrate, and reruns every evidence command after the fix. Use when docs/plans/review-<date>.md exists and its findings should be fixed, or as the fix round of baukit-factory.
---

# Fix a review

A review doc is a plan whose tasks are findings. This skill makes sure the fix round works only on findings
that still reproduce, and proves each fix with the same command that found it.

## Arguments

Read them from `$ARGUMENTS` (Claude Code passes the text after `/baukit-fix-review`; in Codex, take them from
the request).

| Argument | Default | Meaning |
|---|---|---|
| `<review doc>` | required | Path to `docs/plans/review-<date>.md`. |
| `--min-severity LEVEL` | `low` | Fix findings at this severity or above. Lower ones are marked `[-]` with "below the fix threshold" in the Log. |
| orchestrate arguments | as in `baukit-orchestrate` | `--model`, `--effort`, `--max-agents`, `--branch`, `--state-dir`, passed through. |

## Steps

### 1. Recheck every finding

For each open `RV-n` task (`[ ]`) in the review doc:

1. Run its evidence command from the repo root at the current `HEAD`.
2. If it no longer shows the problem, mark the task `[-]` and add a Log line: date, `RV-n`, "no longer
   reproduces", the command and its output in one line.
3. If the evidence command itself is broken (a path that moved, a rule renamed), fix the command in the doc,
   rerun it, and log the change.
4. If its acceptance command already exits 0 while the evidence still shows the problem, the acceptance
   command is too weak. Write a stronger one before any agent starts.

### 2. Hand the rest to orchestration

Follow the `baukit-orchestrate` skill with the review doc as the plan and the passed-through arguments. Its
rules apply unchanged: briefs with owned files, your own rerun of every acceptance command, the shortcut
checklist, `[x]` only after your check.

Each agent brief lists the `RV-n` entries it owns with their evidence and acceptance commands, so the agent
starts by reproducing the problem.

### 3. Prove the fix

After the last wave merges into the integration branch:

1. Rerun every evidence command of every `RV-n`, including those marked `[x]`. Each must now pass or print
   nothing.
2. Rerun every acceptance command. Each must exit 0.
3. A finding whose evidence still reproduces goes back to `[ ]` with a Log line and into the next wave.
4. Log the result: date, findings fixed, dropped and reopened, and the integration branch head sha.

### 4. Report

Give the counts by severity of fixed, dropped and reopened findings, the branch and head sha, and whether any
finding of severity medium or higher is still open. `baukit-factory` uses that last answer to decide on
another review round.

## Rules

- Never mark a finding fixed because the agent says so. The evidence command decides.
- A finding the agent disputes goes to the refuter brief of `baukit-review` again, not straight to `[-]`.
