# Agent brief template

Copy to `<state-dir>/briefs/<name>.md`, one per agent. Keep it short: the plan holds the detail.

```markdown
# <name>: <task IDs>

Worktree `<repo>-worktrees/<slug>-<name>`, branch `task/<slug>-<name>` from `<integration branch>` at
`<sha>`. Read `<state-dir>/briefs/common.md` first. Report: `<state-dir>/reports/<name>.md`.
Scratch: `<scratch dir>/<name>`.

Tasks: <IDs> in the plan, section "<section>", and decisions <IDs>.

## Owns

- `<path>`
- `<path>`

## Inputs

- <Files, reports or findings to read first. For review findings: the RV-n entries with their evidence
  commands.>

## Requirements

- <Anything the plan leaves open that this agent must decide one way.>

## Acceptance

- `<command>`, exit 0.
- `<command>`, exit 0.
- A test that fails without the change, shown once in the report.

Agents working at the same time: <name> (<owned paths>), <name> (<owned paths>).
```
