---
name: baukit-docs
description: Clean up a Baukit product's docs so `baukit check docs` passes and every fact has one owner. Use when a product's `docs/` holds plans, audits, upgrade or adoption trackers, catalogs with counts or drifted template copies, when `baukit check docs` fails, or before a first release.
---

# Clean up a Baukit product's docs

The goal is a `docs/` folder a new developer, an operator and an auditor can each use without
reading the rest. Every file has one job, every fact lives in one file, and `docs/README.md` links
everything. `baukit check docs` enforces the shape. This skill does the judgment work the check
cannot.

Work in a branch. Read `CLAUDE.md`, `baukit.toml` and `docs/README.md` first. Read
[examples.md](examples.md) before writing any doc, so you copy a format instead of inventing one.

## What stays and what goes

Keep: `README.md`, `CLAUDE.md` and `AGENTS.md`, ADRs, `docs/threat-model.md`, runbooks (one per
alert), `docs/incident-response.md`, user and feature guides, API notes OpenAPI cannot express,
compliance statements, `CHANGELOG.md`, `docs/architecture.md` and the `docs/README.md` index.

Delete: finished plans, audits, upgrade and adoption trackers, catalogs that state counts,
hand-written REST references (OpenAPI is the reference), and agent session notes. Delete, do not
archive. Git history is the archive.

An open plan lives in `docs/plans/<slug>.md` until every item is `[x]` or `[-]`. It has an `Issue:` link and an
`End: YYYY-MM-DD` line, at most 60 days away. No code reads a file in `docs/plans/`.

`baukit check docs` finds most of the second list by name and by content: a name that ends in `plan`, `audit`,
`adoption`, `results`, `validation` or `handover`, a date or a review round in the name, a folder such as
`archive/`, `evidence/` or `reports/`, and a text with a work status column, a dated log, milestone IDs in headings
or commit hashes. It also fails on a baukit version other than `template_version` and on a file over 400 lines.
The rule table in `<baukit>/docs/guide/cli.md` lists every kind. Renaming a tracker so that it passes is not a cleanup.

## Steps

1. **Inventory.** List `docs/**` and root `*.md` with line count and last commit date. A plain
   `'*.md'` pathspec also matches every fixture and app README, which the check does not read:

   ```sh
   git ls-files -- ':(glob)docs/**/*.md' ':(glob)*.md' | while read -r f; do
     printf '%s\t%s\t%s\n' "$(wc -l < "$f")" "$(git log -1 --format=%cs -- "$f")" "$f"
   done
   ```

   Put each file in one class from the lists above: keep, rewrite, or delete. Write the table into
   the PR description, not into the repository.

2. **Template copies.** Render the template with the CLI of the pinned `template_version` from
   `baukit.toml`: `baukit new <name>` with the product's flags in a scratch directory, then diff
   `docs/`. A newer CLI renders newer docs, and `baukit check template-files` only prints a note
   when the versions differ. A template-owned file that differs goes back to the render. Product
   sections in it move to a product doc first, and that doc links the template page.
   A recipe the template no longer renders (`navigation-recipe.md`, `resource-budgets.md`,
   `fake-providers.md`, `syncable-tables.md`, `outbound-providers.md`) is deleted only once the
   pinned version renders the "Baukit guide" section of `docs/README.md`. Before that, the guide
   page does not exist at the pinned tag, so the recipe stays and the index lists it.

3. **Plans, audits and trackers.** For each one:
   - File every open item as an issue (`gh issue create`), one issue per item, and link it in the PR.
   - Turn each decision that still holds into an ADR (step 6).
   - Check each audit finding against the code. A fixed finding needs no issue. A finding that
     still reproduces gets an issue with the command that shows it.
   - Delete the file.
   - Fix every link to it: `git grep -n '<file name>'`. An ADR or a doc that cites the file for
     history links its last version as a permalink (`blob/<commit>/docs/<file>`); other docs link
     the doc that now owns the fact, or drop the sentence.
   - Without permission to file issues, as in a dry run, list each open item in the report instead.

   A feature guide can be about a plan. `weekly-plan.md` passes. Give another one a name that does not end in
   `plan`, such as `pricing.md`, or waive it with the reason.

4. **Dedupe.** Give every fact one owner. A guide links to the ADR, the threat model, OpenAPI or
   baukit's guide instead of restating them. When two files say the same thing, keep the one the
   reader would look in first and replace the other with a link.

5. **Scrub.** Remove baukit version numbers, counts that go stale ("12 endpoints", "40 tests"), home directory paths on Linux or macOS and other machine
   paths, and dated status logs ("2026-11-03: done X"). State what is true now. Plain Markdown,
   sentence-case headings, active voice, no em dashes.

6. **ADRs.** A product rendered before the ADR index existed has no `docs/adr/README.md`. Copy it
   from the render of step 2 and fill its index table. Bring each ADR to the format there:
   `## Status` whose first line starts with a value from the vocabulary (`Superseded by 0008`,
   not `Superseded by [ADR 0008]`), `## Context`, `## Decision`, `## Enforced by`, `## Consequences`, `## History`.
   `Enforced by` names the test, lint or gate step that fails when someone breaks the decision.
   "Nothing." is allowed and is a signal to add a check. Number new ADRs after the highest one and
   add a row to the index.

7. **Threat model and runbooks.** Hand every `TODO(owner)` row in `docs/threat-model.md` to the
   `baukit-threat-model` skill. Do not fill rows here. Each alert in `deploy/observability/rules/`
   has a runbook in `docs/runbooks/`, and each runbook has an alert. The strict gate's
   `metric-names` step checks the pairing. Run it with
   `sh scripts/quality-gate.sh --step metric-names`. Write a missing runbook from the example.

8. **Index.** Write `docs/README.md` grouped by reader: operators (incident response, runbooks),
   security and compliance (threat model, statements), developers (ADRs, architecture, tooling
   notes), users (feature guides). One line per doc that says when to read it. Keep the "Baukit
   guide" section the template renders.

9. **Check.** Run `baukit check docs` and fix every finding. A waiver in `baukit-check.toml`
   needs a reason that names why the finding is correct for this product, not why fixing it is
   inconvenient. Run the product's markdown link check too.

10. **Commit.** Commit deletions apart from rewrites, so a reviewer can read each rewrite as a
    diff and each deletion as a list. Commit the rewrites first: they remove every link to the
    files the second commit deletes, so the link check passes on both commits.

    ```sh
    git commit -m "docs: index docs, bring ADRs to the format" -- <rewritten files>
    git commit -m "docs: delete finished plans, trackers and audits" -- <deleted files>
    ```

## Done means

- `baukit check docs` passes without a new waiver, or each new waiver has a reason a reviewer accepts.
- Every deleted plan or audit has its open items filed as issues, listed in the PR.
- No doc states a count, a machine path or a dated status line.
- `docs/README.md` reads as a table of contents a new team member could start from.

## Common mistakes

- Moving a finished plan to `docs/archive/` instead of deleting it.
- Copying a whole audit into an issue. File one issue per open finding, with a reproduction.
- Writing an ADR for something nobody chose. An ADR records a decision with an alternative.
- Restating the OpenAPI document in Markdown. Link `backend/openapi.json` and note only what the
  schema cannot say, such as ordering guarantees or rate limits.
- Filling `TODO(owner)` rows with guesses. Hand them to `baukit-threat-model`.
