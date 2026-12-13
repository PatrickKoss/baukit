# The gate checks that the code follows its models

The strict gate has a new step, `model-traces`. It runs `baukit models verify`, which runs the paired test
of each TLA+ model with a trace spec and lets TLC check the traces the test writes. Before, the gate
checked only the golden traces, so an event that the code had stopped writing went unnoticed.

Only products with `profile = "strict"` have to act. Without a `<Name>Trace.tla` under `models/` the step
does nothing, and the first section is all you need.

## Copy the template files

[Copy the template-owned files](../guide/upgrading.md#copy-the-template-owned-files), which include
`scripts/quality-gate.sh`, `docs/quality-gate.md` and `.github/workflows/nightly.yml`. Copy `models/README.md`
too, which your product owns. The step `models` no longer checks golden traces. `model-traces` does.

## Declare the paired tests

Add one entry per model with a trace spec to `models/verify.toml`:

```toml
[[paired]]
model = "Payment"
command = ["cargo", "test", "--manifest-path", "backend/Cargo.toml", "--test", "payment_trace", "--", "--include-ignored"]
```

With one test program per crate, as in new products, the command ends in
`"--test", "integration", "payment_trace", "--", "--include-ignored"`.

The command runs in the repository root with `BAUKIT_TRACE_DIR` set. Set `runs = "directory"` when several
processes or sinks of the test write into one directory and belong to one run. A model without an entry
fails the step.

When the test covers code outside the backend, add the step to the globs of that code in `baukit.toml`:

```toml
[quality.affected]
"web/src/**" = ["web", "model-traces"]
```

## Declare one bug per test

Give each entry a `mutant` with a line whose loss breaks the protocol, for example the check of the attempt
number. The nightly workflow plants it in a copy and fails when the traces still pass:

```toml
mutant = { file = "backend/crates/app/src/payment.rs", old = "AND attempt = $2", new = "" }
```

Run `sh scripts/quality-gate.sh --step model-traces` and `--step model-mutants` once before the merge.
