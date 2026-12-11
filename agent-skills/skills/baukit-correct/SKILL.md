---
name: baukit-correct
description: Find the mistakes agents made more than once, from written-down corrections (Sent back lines in plan Logs, refuted or repeated review findings, reverts and fixup commits), and fix each mistake class at the highest level that works, from architecture down to an agent rule, proving every new rule fails on the real past mistake. Use when a plan or review round has finished, when the same send-back reason keeps coming up, or before a release.
---

# Turn repeated corrections into checks

A correction that someone writes twice is a missing check. This skill finds the corrections a repo already
recorded, groups them, and makes each repeated mistake impossible or caught by the gate, so nobody writes the
third correction. The idea comes from the `correct` skill in pstack (cursor/plugins, MIT, Lauren Tan); this is
baukit's own version, built on `baukit check`, ast-grep rules and the ADR index.

## Arguments

Read them from `$ARGUMENTS` (Claude Code passes the text after `/baukit-correct`; in Codex, take them from the
request).

| Argument | Default | Meaning |
|---|---|---|
| `--since REF` | the last release tag | A date (`2026-11-01`) or a git ref. Only corrections after it count. |
| `--max-classes N` | `3` | Mistake classes to fix in this run, most frequent first. The rest go into the reply. |

## Steps

### 1. Collect the corrections

Read only corrections someone already wrote down with evidence. [sources.md](sources.md) lists where they
live and the commands that list them: Sent back lines in plan Logs, refuted and repeated `RV-n` findings,
reverts and fixup commits. Do not read agent transcripts or chat history: they hold private data and cost far
more to read than they give.

Write each correction as one line: date, source (`path:line` or commit sha), what was wrong, and what the
fix was. Drop a correction you cannot tie to a file, a line or a commit.

### 2. Group them into mistake classes

A class is one kind of wrong move, named by what the agent did, such as "built a raw HTTP client instead of
using the egress crate" or "re-blessed snapshots without reading the diff". Two corrections belong together
when the same check would have caught both. A class counts only once it has happened at least twice; list
one-off corrections in the reply and leave them alone.

### 3. Pick the highest level that works

For each class, take the first level in this list that would have stopped every correction in it:

1. **Architecture.** One owner per piece of state, one supported way per task, and the wrong import or path
   fails to compile or resolve. Move or delete the second way.
2. **Types.** A constructor, newtype or enum that cannot hold the bad state, so the mistake does not compile.
3. **A check.** A `baukit check` rule or an ast-grep rule under `lint/ast-grep/rules/` with a test under
   `lint/ast-grep/rule-tests/`. Its message names the file, type or function to use instead, not only what is
   wrong.
4. **A test** that fails on the wrong behavior.
5. **An agent rule** in `lint/agent-rules.md`. Last, and only for judgment calls no tool can decide.

Write down for each class why every higher level did not work. "Too much effort" is a reason only with an
estimate.

### 4. Prove the fix catches the real mistake

For each new check, type or test:

1. Check out or re-apply the real past mistake from the evidence (the reverted commit, the diff that was sent
   back), in a throwaway worktree.
2. Run the new check and see it fail with its message.
3. Restore the fix and see it pass. Put both commands and their exit codes in the commit message body.

A rule that does not fail on the real mistake is not done. An agent rule cannot be proven this way; say so.

### 5. Commit one class at a time

One commit per class, with a conventional message (`fix(lint): ...`, `refactor(<crate>): ...`). Record the
rule where the repo already lists rules, not in a new tracking file:

- The ADR the class belongs to gets a line in its `## Enforced by` section that names the check or test, so
  the ADR index stays the table of rules and their checks. Write a new ADR only when no existing one covers
  the rule.
- An agent rule in `lint/agent-rules.md` ends with `Enforced by:` and the check, or `judgment` if none.
  `baukit check agent-docs --fix` then copies the block into `CLAUDE.md`.

Run the repo gate steps the changed paths map to before each commit (see `baukit-plan` step 1).

## Reply

For each class: its name, the corrections (date and source), the level picked, why no higher level worked,
the commit sha, and the fail-then-pass commands. Then the one-off corrections you left alone, and the classes
beyond `--max-classes`.

## Rules

- Evidence only from written records. No transcripts, no guesses about why an agent did something.
- Do not loosen an existing rule, raise a budget or add an allowlist entry to make a new rule pass.
- A class fixed by an agent rule alone stays on the list for the next run: if it repeats, move it up a level.
