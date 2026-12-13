---
name: baukit-review
description: Review a repository, a diff or a path with read-only lanes (adoption, maintainability, security, reliability, correctness, observability, docs, and for a diff a break lane that proves or refutes the change's safety with a repro), have a refuter agent check every finding, and write docs/plans/review-<date>.md with RV-n findings that baukit-orchestrate can run. Use when a change needs a review before shipping, after baukit-orchestrate finishes, or to audit a product built with baukit.
---

# Review with evidence

Every finding names a file, a command that shows the problem, and a command that passes once it is fixed. A
second agent tries to refute each finding before it lands, so the fix round works only on real problems.

## Arguments

Read them from `$ARGUMENTS` (Claude Code passes the text after `/baukit-review`; in Codex, take them from the
request).

| Argument | Default | Meaning |
|---|---|---|
| scope | `all` | `all` for the whole repo, `diff <base>` for the changes since a ref or sha, or a path. |
| `--lanes LIST` | all core lanes | Comma-separated lanes from [lanes.md](lanes.md). `break` is a core lane for `diff <base>` only. Add `qa` or `accessibility` to run the optional ones. |
| `--max-agents N` | `6` | Lane agents running at once. |
| `--model NAME` | `opus` | Model for lane and refuter agents. |
| `--effort LEVEL` | `low` | Reasoning effort for lane and refuter agents. |
| `--out PATH` | `docs/plans/review-<date>.md` | Where the review doc goes. Point it outside the checkout for a report-only review. |

## Steps

### 1. Pin the scope

Record `git rev-parse HEAD`. For `diff <base>`, list the files with `git diff --name-only <base>...HEAD`; lanes
read only those files and what they call. Read the repo's `CLAUDE.md` and its gate (see `baukit-plan` step 1).

Create the state dir and one subdirectory per lane before any agent starts; read-only agent types cannot create
them. When the file list is larger than one agent reads well (a few hundred files), split each lane by top-level
path (`cli/`, `rust/`, `templates/`, `deploy/`, `typescript/`) and give each agent one group, so no area goes
unread. The Log names any group no agent covered.

### 2. Run the tools first

Run these from the repo root and save their output in the state dir (`~/.cache/<repo>-orchestrator/review-<date>/`):

- `baukit check`. Each finding is a candidate RV entry; its evidence command is `baukit check <rule>`.
- `baukit doctor` in a generated product (it needs `baukit.toml`). Each problem line is a candidate.
- The repo gate, or for `diff` scope only the steps the changed paths map to. A red step is a finding of
  severity high. When the machine rules forbid the gate, or the diff maps to the full gate, record "gate not
  run" in the Log; lanes then run only narrow tests and say which.

Lanes cite this output instead of re-deriving it by hand.

### 3. Run the lanes

Start one read-only agent per lane, at most `--max-agents` at once. Each gets its section of
[lanes.md](lanes.md), the scope, the tool output, and the finding format below. In Claude Code use the Agent
tool with a read-only agent type; without subagents, run the lanes yourself one after the other. The
adoption lane also gets [adoption-catalog.md](adoption-catalog.md).

The `break` lane writes code, but only in its own throwaway worktree, never in the reviewed checkout.

A finding has:

- a severity: `critical` (data loss, auth bypass, secret leak), `high` (wrong behavior a user hits, a red gate),
  `medium` (a missing control, test or limit that will bite), `low` (maintainability, docs);
- evidence: `path:line` and what is wrong;
- an evidence command that shows the problem today (exits non-zero or prints the bad line);
- an acceptance command that exits 0 only once it is fixed;
- the files a fix would own.

### Second vendor

The refuter and the `break` lane run on a different vendor than the other lanes when one works: on Codex when
`codex exec --skip-git-repo-check 'reply ok' </dev/null` answers, otherwise on Claude. Being on `PATH` is not
enough: the configured model may be unavailable for the account. Pass `</dev/null` to every `codex exec`,
or it waits for more input on stdin. Two vendors
miss different bugs, and a refuter on the lane's own model tends to agree with it. The review doc's Log names
the model each lane and the refuter ran on.

### 4. Refute every finding

Collect the findings, drop duplicates, then give each one to a refuter agent with
[refuter-brief.md](refuter-brief.md). The refuter runs the evidence command and reads the code around it, and
answers `holds`, `refuted` (with the proof) or `downgrade` (with the new severity). A finding without a command
that reproduces it is refuted. Keep findings that hold, apply
downgrades, and list refuted ones in the Log with the reason. You decide ties; read the code yourself.

### 5. Write the review doc

Write the doc at `--out` from the plan skeleton in
[../baukit-plan/plan-template.md](../baukit-plan/plan-template.md):

- `Issue:` and `End:` lines in a product, because `baukit check docs` reads the doc as an open plan. File the
  issue when the user agrees; for a report-only review, point `--out` outside the checkout instead.
- Status line with the scope and base sha. One workstream per lane that has findings.
- The short version: one line per critical or high finding.
- One task per finding, `RV-<n>`, in the order critical, high, medium, low:

  ```markdown
  - [ ] **RV-3** (high) Webhook route skips the rate limiter.
    - Evidence: `backend/crates/app-bin/src/routes.rs:88` merges `webhooks()` after `rate_limited(...)`.
    - Evidence command: `baukit check security`
    - Acceptance: `baukit check security && cargo test -p app-bin webhook_rate_limited`
    - Owns: `backend/crates/app-bin/src/routes.rs`, `backend/crates/app-bin/tests/webhooks.rs`.
  ```

- Waves with disjoint ownership, Progress left empty, Log with the tool runs, the model of each lane and of the
  refuter, every refuted finding, and the break lane's checked facts.

The doc goes to `baukit-orchestrate` or `baukit-fix-review` unchanged.

## Rules

- Lanes and refuters are read-only, except the `break` lane in its throwaway worktree. This skill changes no
  code in the reviewed checkout.
- No finding without an evidence command. "Consider improving X" is not a finding.
- Report counts by severity, the doc path and the refuted count in your final message.
