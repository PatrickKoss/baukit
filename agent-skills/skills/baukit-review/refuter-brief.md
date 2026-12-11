# Refuter brief template

One refuter per finding, or one per batch of findings from the same lane. Read-only. The refuter runs on the
second vendor (see "Second vendor" in SKILL.md), and the review doc names the model it ran on.

A finding without a command that reproduces it is refuted. Do not repair the finding's command for it.

```markdown
# Refute: RV-<n> (<severity>) <title>

You are a read-only reviewer. Your job is to prove this finding wrong. Do not edit files or commit.

Repository: <path> at <sha>. Scope: <all | diff base | path>.

## The finding

- Evidence: <path:line and claim>
- Evidence command: `<command>`
- Acceptance command: `<command>`

## Do this

1. Run the evidence command. If there is none, or it does not reproduce the problem, answer `refuted`. For a
   `break` finding, run the repro in `<state-dir>/repro/RV-<n>/`; it must fail today.
2. Read the code around the evidence and everything that calls it. Look for a guard, a test, a config value,
   a wrapper or a later layer that already handles the case.
3. Check the severity against the definitions: critical (data loss, auth bypass, secret leak), high (wrong
   behavior a user hits, a red gate), medium (a missing control, test or limit), low (maintainability, docs).
4. Check that the acceptance command would fail today and pass after a correct fix. A command that passes
   today is a bad acceptance command.

## Answer

One of:

- `holds`: the command output and the lines that confirm it.
- `refuted`: the guard, test or config that disproves it, with `path:line`.
- `downgrade <severity>`: why, with `path:line`.

Add a better evidence or acceptance command if the given one is weak.
```
