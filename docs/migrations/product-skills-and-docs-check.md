# Rendered skills and the docs check

`baukit new` renders every agent skill that fits the product, and two checks read more than before.

## Skills

The template writes all product skills into `.claude/skills` and `.agents/skills`. Skills for a client come with
`--web` or `--mobile`, and `baukit-offline-sync` with `--mobile`.

1. Delete the links, hand copies and older copies of `baukit-*` and `qa` skills in both folders.
2. Copy both folders from a fresh render with the product's manifest, as [upgrading.md](../guide/upgrading.md)
   shows, then run `baukit check template-files --update`.
3. Move rules that only your product needs into a skill with another name.

`baukit check agent-docs` fails while `CLAUDE.md` names a skill that one folder lacks, and while a link in
`CLAUDE.md` or a symlink under `.claude/` or `.agents/` points out of the repository. Run
`baukit check agent-docs --fix` for the managed block, which now says where the baukit checkout is.

## Docs check

`baukit check docs` finds trackers by folder, by name and by content instead of by a checklist. A plan needs a
linked issue and an end date. [Product docs](../guide/cli.md#product-docs) lists every rule.

1. Run `baukit check docs` and delete what the team no longer needs. Git keeps it.
2. Add an issue link and `End: YYYY-MM-DD` to each file in `docs/plans/`.
3. Add a waiver with a reason for a file that has to stay.
4. Set `docs_policy = "enforce"` under `[quality]` in `baukit.toml`, and copy `scripts/quality-gate.sh` or
   `.github/workflows/ci.yml`. The gate then runs the rule. Without the key it does not.

A plan that links its issue and ends:

```markdown
# Export invoices

Issue: https://github.com/example/shop/issues/12
End: 2027-01-31
```
