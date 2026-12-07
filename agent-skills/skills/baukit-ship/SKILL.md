---
name: baukit-ship
description: Finish a plan or review run. Checks every task is done, runs the full gate, deletes the finished plan, opens the PR and waits for CI, merges only with --merge, releases only through the repo's documented release path, and cleans up worktrees and orchestration state. Use when baukit-orchestrate or baukit-fix-review reports everything done, or as the last step of baukit-factory.
---

# Ship a finished plan

Shipping turns an integration branch into a merged, released change and removes the working material: the
plan, the worktrees, the state dir. It never merges or releases on its own initiative.

## Arguments

Read them from `$ARGUMENTS` (Claude Code passes the text after `/baukit-ship`; in Codex, take them from the
request).

| Argument | Default | Meaning |
|---|---|---|
| `<plan>` | the only file in `docs/plans/` | Plan or review doc to ship. Name it when there are several. |
| `--merge` | off | Merge the PR once CI is green. Without it, stop after CI with the PR open. |
| `--release patch\|minor` | off | Release after the merge through the repo's documented release path. Needs `--merge`. |
| `--branch NAME` | from the plan's Progress | Integration branch to ship. |

## Steps

### 1. Check the plan is finished

Every task in the plan is `[x]` or `[-]`, and every `[-]` has a reason in the Log. Any `[ ]` or `[~]` stops
the skill: report the open IDs and hand back to `baukit-orchestrate`.

### 2. Run the full gate

Run the repo's full gate on the integration branch head: `scripts/ci-gate.sh` in baukit,
`scripts/quality-gate.sh` in a strict product, otherwise every command its CI workflow runs. Follow the
machine's slot or lock protocol if the repo's CLAUDE.md defines one. Check the exit code itself; do not pipe
the gate into `tail` and read success from the last line. A red step stops the skill. Log the result.

### 3. Delete the finished plan

`git rm docs/plans/<slug>.md` and commit (`docs: remove the finished <slug> plan`). Copy it into the state dir
first, so the record survives outside the repo. Decisions worth keeping belong in an ADR, not in the plan.

### 4. Open the PR and wait for CI

1. Push the integration branch and open a PR with `gh pr create`. The body summarizes the workstreams, the
   gate result and what was dropped.
2. Wait for CI on the pushed commit. Use the full sha (`git rev-parse HEAD`); `gh run list --commit` returns
   nothing for a short sha. Poll `gh run list --commit <full sha> --json status,conclusion` with a sleep
   between polls and an iteration cap (for example 60 polls of one minute). On the cap, stop and report.
3. A red run: read the failing log (`gh run view <id> --log-failed`), fix it on the branch, rerun the gate
   steps it maps to, push, and wait again.

### 5. Merge and release

- Without `--merge`, stop here and report the PR URL and the green run.
- With `--merge`: ask the user and wait unless the caller already holds their approval (the second checkpoint
  of `baukit-factory`). Then merge with the repo's merge style (`gh pr merge --merge` when CLAUDE.md does not
  name one).
- With `--release`: follow the release path the repo documents, and only that. In baukit that is
  `docs/releasing.md`: `scripts/release-train.sh` with the bump, `scripts/check-version-coherence.py --tag`,
  then the tag push. In a product, use the path its CLAUDE.md or `docs/` names. No documented path means no
  release: report that and stop.

### 6. Clean up

1. `git worktree remove` every worktree of this plan whose branch is merged, then `git worktree prune`.
   Delete merged agent branches. Ask before forcing removal of a worktree with uncommitted work.
2. Remove Docker resources the run created (compose projects, test containers, throwaway clusters). Never
   touch resources that existed before the run.
3. Delete the state dir after the copied plan and reports are no longer needed, or tell the user where it is.

### 7. Report

PR URL, merge commit, release tag if any, the gate result, and what was cleaned up.
