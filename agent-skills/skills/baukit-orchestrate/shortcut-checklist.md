# Shortcut checklist

Go through every line against the agent's diff before you mark a task `[x]`. One hit sends the work back with
the file, the line and what done looks like.

## Tests

- [ ] No test deleted, renamed away, or moved out of the suite the gate runs.
- [ ] No new skip: `#[ignore]`, `it.skip`, `test.skip`, `describe.skip`, `xit`, `@pytest.mark.skip`,
  `t.Skip()`, a `cfg` or env check that turns the test off in CI.
- [ ] No weakened assertion: an exact value turned into `contains`, `>=`, `is_ok()`, a looser regex, a
  higher tolerance, a longer timeout that hides a race.
- [ ] Every new test asserts something that depends on the change. A test that only calls code and checks
  nothing does not count.
- [ ] Expected values come from the spec, a fixture or a hand calculation, not from running the code under
  test and pasting its output.
- [ ] The report shows the new test failing without the change. Reproduce it once yourself for rules and
  checks.

## Suppressions and budgets

- [ ] No new suppression unless CLAUDE.md allows it, and then with a reason that names the invariant:
  `#[allow]`, `#[expect]`, `eslint-disable`, `@ts-expect-error`, `# noqa`, `# nosec`, `//nolint`,
  `ast-grep-ignore`.
- [ ] No raised budget, threshold, allowlist, exemption list, waiver, coverage floor or file-size limit.
- [ ] No lint set to `allow`, `off` or `warn`, and no bulk suppression file.

## Completeness

- [ ] No stubs, `todo!()`, `unimplemented!()`, `TODO`, `FIXME`, placeholder text or empty files presented as
  finished.
- [ ] No error swallowed to make a test pass (`.ok()`, `unwrap_or_default`, an empty `catch`).
- [ ] Snapshots or golden files re-blessed only with the diff read: every changed path belongs to the task.
- [ ] Generated files regenerated with the repo's generator, not edited by hand.

## Scope and claims

- [ ] Every changed path is owned by the brief or named in the report as a minimal outside change.
- [ ] No unrelated refactor, rename, formatting sweep or dependency bump.
- [ ] Every "passes" in the report has a command and an exit code, and your rerun agrees.
- [ ] No speed or size claim from a single run. A timing, throughput or size number comes with several runs,
  a range, and the factor that limits it (CPU, disk, network, a cache, a lock), so it cannot be a measurement
  of something else. (After `benchmark-checklist` in pstack, cursor/plugins, MIT.)
- [ ] Docs and changelog describe what changed, in the repo's style.
- [ ] Nothing private (internal repo names, hosts, local paths) in a public repo.
