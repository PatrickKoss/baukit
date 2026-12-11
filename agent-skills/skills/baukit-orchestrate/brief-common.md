# Common brief template

Copy to `<state-dir>/briefs/common.md` and fill the placeholders. Every agent brief points here.

```markdown
# Rules for every <plan title> agent

You implement part of the plan `<repo>/docs/plans/<slug>.md`. Read it once, then your own brief. The
orchestrator owns the plan: do not edit it.

## Where you work

- Your worktree is `<repo>-worktrees/<slug>-<name>` on branch `task/<slug>-<name>`, cut from
  `<integration branch>`. Work and commit only there. Never touch the main checkout, other worktrees or
  branches. Do not push or merge.
- Read `CLAUDE.md` in the worktree first. Its rules are not optional.
- Stay inside the files your brief gives you. If you must touch another file, keep the change minimal and
  name it in your report. Shared files take only the lines your task needs.
- Commit messages follow the repo's convention<, and end with the attribution line from CLAUDE.md>.

## Machine rules

- <Resource limits from CLAUDE.md: job counts, nice levels, caches.>
- <Heavy work: which commands count as heavy and the slot or lock protocol, if CLAUDE.md defines one.
  Otherwise: no full gate, no clusters, no Docker test runs unless your brief says so.>
- Scratch files go into `<scratch dir>/<name>`, never into another agent's directory.
- If a command is denied, stop that line of work and report the denial. Do not reach the same result
  another way.

## What counts as done

- Every acceptance command of your tasks ran, and your report gives each with its exit code. A criterion
  you could not meet is reported as not met, with the reason. Never claim a check you did not run.
- No shortcuts. See the list the orchestrator checks: deleted, skipped, ignored or weakened tests;
  suppressions without a reason that names an invariant; budget, allowlist or exemption raises; stubs,
  TODOs or placeholders presented as finished; tests that assert nothing; expected output copied from the
  code under test; snapshots re-blessed without reading the diff; scope creep.
- Every new rule, check or behavior has a test that fails without the change. Show that once (revert, run,
  restore) and put the command and output in the report.
- Docs: update the guide page or README that describes what you changed. Changelog lines go under the
  unreleased heading.

## Report

Write `<state-dir>/reports/<name>.md` in the shape below. Your final message is the same in short.
The orchestrator reruns your acceptance commands and reads every diff.

- Header: branch, last commit (full sha), "nothing pushed or merged".
- Per task ID: commits, what changed by file, and the test that fails without the change (command, the
  failing line, restored).
- Acceptance: a table of every command with its exit code.
- Deviations from the plan or brief, and why.
- Files outside your list, with the minimal change and why.
- Not done or not verified: each criterion not met and each check not run, with the reason.
```
