# Gate steps report what they checked

Every step of the strict gate prints a line such as `gate: rust-tests checked 412, skipped 3`. A step
that checked nothing fails, and so does a step that reports no count. Before, a test filter that matched
nothing, or a lint whose glob went stale, passed like a run that checked everything.

Only products with `profile = "strict"` have to act.

## Copy the template files

[Copy the template-owned files](../guide/upgrading.md#copy-the-template-owned-files). New files
are `scripts/gate_counts.py`, `scripts/gate_counts.test.py`, `scripts/step_count.py` and
`scripts/step_count.test.py`.

## Allow the steps that are empty on purpose

Add the steps that have nothing to check in your product to `baukit.toml`, each with the reason:

```toml
[quality.allow_empty]
metric-names = "no product metrics yet"
models = "no model under models/ yet"
models-inductive = "no model with an inductive invariant yet"
native-lint = "no Kotlin source yet"
rust-doctests = "no doc example yet"
```

Take only the lines that apply. Remove a line once the step has something to check. A name that is no gate
step fails the gate and `baukit doctor`.

## Report a count from your own steps

Each `step_<name>` function in `scripts/quality-gate.local.sh` reports what it checked, or why it cannot
say. That includes the functions that replace a template step. `count` and `counted` come from
`scripts/quality-gate.sh`:

| The step | Add |
| --- | --- |
| runs unittest files | `count tests scripts/a.test.py scripts/b.test.py` in place of the `python3` calls |
| runs `unittest discover` | `count discover DIRECTORY 'test_*.py'` in its place |
| runs `node --test` | `run_node_tests NAME COMMAND...` around the command |
| writes a JUnit report | `count junit REPORT.xml` after the run |
| runs Jest | `--json --outputFile=REPORT`, then `count jest REPORT` |
| runs Playwright | `use_playwright_report NAME` before and `--reporter=line,html,json` on the command, then `count playwright "$playwright_report"` |
| runs `cargo test` | `count cargo-tests MANIFEST ARGUMENT...` with the same arguments |
| runs nextest | `use_nextest_report` before and `--tool-config-file "baukit:$nextest_config"` on the command, then `count junit "$nextest_report"` |
| lints files | `count files "shell scripts" '*.sh'` with the globs the tool gets |
| knows its own number | `count checked NUMBER WHAT`, and `count skipped NUMBER REASON` for what it left out |
| has nothing to do in this run | `count empty REASON` |
| installs or builds | `count uncounted REASON` |

`--or-empty REASON` before `junit`, `jest` or `playwright` allows a run that selects tests by changed
files to find none. Take the count from the tool's report. A number parsed out of the printed text breaks
when the tool words it differently.

The `full-stack-e2e` step counts the tests of the Playwright report that `scripts/full-stack-e2e.sh`
writes, so start Playwright there with the `json` reporter, for example `--reporter=line,json`. The report
holds only the last run. A script with several Playwright runs, or with tests of another kind, appends its
own line to the file in `BAUKIT_GATE_COUNTS`, and the step then leaves the report alone:

```sh
echo "checked $flow_count stack flows" >>"$BAUKIT_GATE_COUNTS"
```

Run `sh scripts/quality-gate.sh --step NAME` for each step you changed. The gate's last lines list the
steps that cannot count, with their reasons.
