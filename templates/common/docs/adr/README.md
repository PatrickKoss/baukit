# Architecture decision records

An ADR records why {{ context.app_name }} is built the way it is today and what that choice
replaced. Each one describes the code as it is, names the check that fails when someone breaks the
decision, and keeps earlier decisions in its History section. `baukit check docs` fails on an ADR
that is missing from the index below, has a status outside the vocabulary, or lacks `Enforced by`
or `History`.

## Status vocabulary

The `## Status` section holds one line. It starts with one of these values, and a date may follow,
for example "Accepted, 2026-12-07.":

- `Proposed` means the decision is written down but the code does not follow it yet.
- `Accepted` means the code follows the decision.
- `Amended YYYY-MM-DD` means the decision was changed in place on that date. History says what changed.
- `Superseded by NNNN` means another ADR replaced the decision.
- `Deferred` means the choice was considered and postponed. The ADR says what would reopen it.

## Format

Copy this into `docs/adr/NNNN-<kebab-title>.md`. Keep the headings in this order.

```markdown
# ADR NNNN: <decision as a sentence>

## Status
Accepted, YYYY-MM-DD.

## Context
What forced a choice. Two paragraphs at most.

## Decision
What the product does today, in present tense. Name crates, types and defaults.

## Enforced by
The test, lint, gate step or type that fails when the decision is broken. "Nothing." is an allowed answer and a signal.

## Consequences
What the product gets and what it gives up.

## History
Earlier decisions this one replaced, with dates.
```

## Index

| Number | Title | Status |
|---|---|---|
{% if context.backend %}| 0001 | [Enforce hexagonal backend boundaries with Cargo crates](0001-backend-boundaries.md) | Accepted |
{% else %}| none yet | Add a row with each new ADR. | |
{% endif %}