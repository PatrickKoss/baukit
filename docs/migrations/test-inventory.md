# Every test file has a gate step

The strict gate has a new step, `test-inventory`. It maps each test file in the repository to the step that
runs it, and fails on a file that no step runs. It reads the files and compiles nothing, so it ends within
seconds.

Only products with `profile = "strict"` have to act.

## Copy the template files

[Copy the template-owned files](../guide/upgrading.md#copy-the-template-owned-files). New files
are `scripts/test-inventory.py`, `scripts/test-inventory.test.py` and `scripts/test-inventory.toml`. The
step also needs the changed `scripts/quality-gate.sh` and the files of
[gate step counts](gate-step-counts.md).

## Fix the orphans

Run the step:

```sh
sh scripts/quality-gate.sh --step test-inventory
```

Each orphan is one line with the reason, such as `orphan web/lib/a.test.ts: no entry names a step for it`.
Pick one of these:

- Move the file to a folder that a step already reads, for example `web/src`.
- Run it from a step of yours in `scripts/quality-gate.local.sh` and add an entry for it.
- Turn on the Cargo feature that the test needs, or drop the feature from `required-features`.
- Delete the test if nothing needs it.

In a product from an older template the first run lists files that the gate does run. The entries of
`scripts/test-inventory.toml` look for the text of the current template, so write your files the same way:

- `web/vitest.config.ts` names each folder in `include` by itself, so write `'e2e/explore/*.test.ts'` and
  `'e2e/stack/*.test.ts'` in place of `'e2e/{explore,stack}/*.test.ts'`.
- `test:scripts` in `mobile/package.json` lists `scripts/back-flow.test.mjs`.

## Describe your own test files

Put entries into `scripts/test-inventory.local.toml`. The template never writes that file.

```toml
[[run]]
step = "stack-flows"
files = ["e2e/flows/*.spec.ts"]
evidence = ["playwright test --config e2e/flows.config.ts"]

[[rust]]
step = "bench-tests"
manifest = "tools/bench/Cargo.toml"
evidence = ["cargo nextest run --manifest-path {manifest} --workspace"]
ignored = ["--run-ignored all"]

[[not_run]]
files = ["e2e/devices/*.spec.ts"]
reason = "needs a phone on the desk"
```

`evidence` lists text that the code of the step has to contain, comments left out. So the entry fails once
the step stops running the files. Use `{ file = "e2e/flows.config.ts", text = "testDir: './flows'" }` for text in
another file. `{path}`, `{name}`, `{stem}`, `{dir}` and `{package}` stand for parts of the test file's path.

A `[[rust]]` entry covers a Cargo workspace. `ignored` is the text that shows that the step runs `#[ignore]`
tests too. Set `features = "all"` when the step passes `--all-features`. A package of its own outside
`backend/` needs its own entry.

The script follows the `mod` lines from each Cargo target, also inside inline modules, and looks for a
module only where Rust looks. A test file in another folder is an orphan. It stops with an error on an
inline module whose folder comes from `#[cfg_attr(..., path = "...")]`.

A `[[not_run]]` entry that matches no file, or only files that a step runs, fails, so the list cannot go
stale. With `optional = true` the entry passes in both cases. Use it for files that a template brings and a
product may drop or run itself.

## Tests that started to run

`scripts-tests` also runs the tests of the GitOps pins, the release dry run and the Keycloak theme.
`web-unit` runs `test:scripts`, and `mobile-unit` runs `mobile/scripts/qa/test_android.py`. Before, only
`ci.yml` or nothing ran them, so a first run can show an old failure.
