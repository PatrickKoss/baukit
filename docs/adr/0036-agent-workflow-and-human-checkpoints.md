# ADR 0036: Agents work from a plan through fixed skills, and a person decides at two checkpoints

## Status

Accepted, 2026-12-11.

## Context

Coding agents now write most changes in baukit and its products. Without a
fixed workflow each run invented its own: plans without acceptance commands,
hand-backs taken at their word, reviews that restated a hypothesis, merges
nobody looked at. The same corrections came back run after run.

Agents need autonomy to be useful, and a person still has to own the
decisions that are hard to undo: the design choices before code is written,
and the merge and release after.

## Decision

The software factory is a chain of agent skills in `agent-skills/skills/`:

1. `baukit-plan` writes `docs/plans/<slug>.md`: decisions with defaults, tasks
   with owned files and an acceptance command each, and waves with disjoint
   ownership. A decision with no safe default is marked **ask**.
2. Checkpoint 1. The person approves or changes the decisions and the waves.
3. `baukit-orchestrate` runs the tasks with parallel agents in worktrees and
   checks every hand-back: it reads the diff, reruns the acceptance commands
   and sends work back with numbered reasons.
4. `baukit-review` reviews the diff in lanes and keeps a finding only with a
   command that reproduces it. `baukit-fix-review` fixes the findings, for at
   most `--review-rounds` rounds.
5. Checkpoint 2. The person sees the gate result and every open finding, and
   approves the merge and the release or stops.
6. `baukit-ship` runs the full gate, deletes the finished plan, opens the pull
   request, and merges or releases only with `--merge` or `--release`.

`baukit-factory` runs the chain and logs each step in the plan, so a stopped
run resumes. `--checkpoints none` skips both checkpoints for repositories
where the owner accepts unreviewed merges. An unanswered **ask** decision
still stops the run. `baukit-correct` turns a correction that came back twice
into a check, a type, a test or an agent rule.

`baukit new` renders these skills into `.claude/skills/` and `.agents/skills/`
as template-owned files, byte for byte, so every product runs the same
workflow at its pinned version.

## Enforced by

- `cli/tests/agent_skills.rs`: `every_skill_has_a_sound_structure` checks each
  skill's name, its "Use when" description, its links, its argument table and
  every `baukit` subcommand, flag and check rule it names.
  `every_rendered_skill_matches_its_source_byte_for_byte` checks the rendered
  copies.
- `baukit check template-files` fails when a product edits a rendered skill.
- Nothing checks that an agent stops at a checkpoint. The skill text says so,
  and the plan's Log shows whether it did.

## Consequences

A person reads two summaries per change instead of every diff, and every
claim in a hand-back is rerun before it counts. Runs cost more agent time,
because of the reruns and the review lanes. A product that wants another
workflow cannot change the rendered skills in place; it adds its own skills
next to them.

## History

- 2026-12-11: accepted with the factory skills and their rendering into
  products.
