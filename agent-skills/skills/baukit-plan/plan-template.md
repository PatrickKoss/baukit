# <Title>: <what the plan ends in>

Status: draft, <YYYY-MM-DD>. Base: `<branch>` at `<short sha>`. Integration branch: `task/<slug>`.

Issue: <https://github.com/owner/repo/issues/N>
End: <YYYY-MM-DD, at most 60 days away>

Status markers: `[ ]` open, `[~]` in progress (agent name), `[x]` done and verified by the orchestrator,
`[-]` dropped (reason in the Log).

| ID | Workstream | Ends in |
|---|---|---|
| <WS> | <name> | <the test, rule, gate step or generated file that enforces it> |

## The short version

1. <One numbered line per workstream: the problem and the fix, in plain words.>

## What exists today

### <Workstream ID>

<Evidence from research, each claim with `path:line` or a command and its output. Only claims you checked.>

## Decisions

Defaults apply unless the user changes them. The user decides the ones marked **ask**.

| ID | Decision | Default | Why |
|---|---|---|---|
| <X1> | <question> | <default, or **ask**> (<who, date> once answered) | <reason> |

## <WS>: <workstream name>

- [ ] **<WS>-1** <task title>.
  - Owns: `<path>`, `<path>`.
  - Steps: <what to change>.
  - Acceptance: `<command that exits 0 only when the task is done>`.

## Verification

| When | Run |
|---|---|
| Every task | its acceptance commands, plus the gate steps its paths map to |
| Every merge into the integration branch | <workspace checks from the repo gate> |
| Before the release | the full gate, and hosted CI green on the PR |

## Order and releases

- <version> (<patch or minor>): <tasks>.

Waves, with disjoint ownership. The orchestrator owns shared files: <changelogs, snapshots, shared modules>.

| Wave | Agent | Tasks | Owns |
|---|---|---|---|
| 1 | <name> | <WS>-1 | `<paths>` |

## Progress

- Orchestrator: <who>. Implementers: <model, effort, at most N at once>.
- Worktrees and state: written by `baukit-orchestrate`.

| Wave | Agent | Tasks | Status |
|---|---|---|---|
| 1 | <name> | <WS>-1 | not started |

### Release checklist

- [ ] All tasks `[x]` or `[-]`
- [ ] Full gate green on the release commit
- [ ] Changelog entries
- [ ] Released through the repo's documented release path
- [ ] This plan deleted

## Open questions

- <ID>: <question>. Answer <date>: <answer>.

## Log

### <YYYY-MM-DD>

- Plan written from <N> research agents. Checked: <claim and how>.
