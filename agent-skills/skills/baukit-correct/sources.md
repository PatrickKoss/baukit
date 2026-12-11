# Where corrections live

Read these, newest first, back to `--since`. Each entry already names what was wrong and the fix.

## Plan Logs

`baukit-orchestrate` writes a `Sent back:` line to the plan Log each time it returns a hand-back, with the
reasons. Read the live plans and the copies the orchestrator keeps in its state dir, because `baukit-ship`
deletes a finished plan from the repo.

```sh
grep -rn "Sent back" docs/plans/
grep -rn "Sent back" ~/.cache/<repo>-orchestrator/*/plan.md
git log -p --since=<date> -- docs/plans/ | grep -n "^-.*Sent back"
```

The last command finds Sent back lines in plans that were deleted after they shipped.

## Review findings

Review docs from `baukit-review` live in `docs/plans/review-<date>.md` and in the state dirs.

- A refuted finding is a correction of the reviewer: the Log says why it was wrong.
- A finding that repeats across two reviews, or that `baukit-fix-review` dropped and that came back, is a
  correction of the implementer.

```sh
grep -rn "refuted" docs/plans/review-*.md ~/.cache/<repo>-orchestrator/*/plan.md
```

## Git history

```sh
git log --since=<date> --oneline --grep='^Revert' --grep='^fixup!' --grep='^squash!'
git log --since=<date> --oneline -i --grep='sent back' --grep='follow-up after review'
```

For each hit, read the commit and the one it fixes: `git show <sha>`. The diff of the original commit is the
real mistake that step 4 of the skill replays.

## Not a source

Agent transcripts, chat exports and memory files. They hold private data and do not name a fix.
