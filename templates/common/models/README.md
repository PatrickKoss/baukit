# TLA+ protocol models

A model describes a protocol of this product that spans transactions, processes or devices and
retries, where a unit test sees only one interleaving. TLC checks every interleaving of a small
instance. `docs/threat-model.md` lists the candidate protocols.

Baukit already checks the protocols of the crates this product uses (job leases, sync pull, erasure,
suite delivery) in its own gate, so this directory holds only protocols the product adds. The
`baukit-model` agent skill walks through writing one.

## Models

| Model | Code | Threat model rows | Paired code-level test |
|---|---|---|---|

Add one row per model directory.

## Naming convention

`baukit models check` and `baukit models trace` find files by name, so keep to these names.

| Path | What it is | Verdict TLC must give |
|---|---|---|
| `<Name>/<Name>.tla` | the model | |
| `<Name>/<Name>.cfg` | the fixed design | no error |
| `<Name>/<Name>_<case>_fixed.cfg` | more settings of the fixed design | no error |
| `<Name>/<Name>_current.cfg`, `<Name>/<Name>_<finding>_current.cfg` | today's code with a known bug | a violated invariant or property |
| `<Name>/<Name>Trace.tla`, `<Name>/<Name>Trace.cfg` | the trace spec that maps logged events to model actions | |
| `verify.toml` | the paired test of each model with a trace spec, run by `baukit models verify` | every trace it writes accepted |
| `<Name>/<Name>Trace.project` | optional: the `args` key that splits a trace per entity, such as `job` | |
| `<Name>/traces/*.ndjson` | golden traces | accepted |
| `<Name>/traces/*_rejected_at_<N>.ndjson` | golden traces the spec must refuse | rejected, line N first unmatched |
| `<Name>/traces/*_invalid_at_<N>.ndjson` | golden traces with a schema error | invalid at line N |

Every model starts with comment lines that say what it covers. `baukit check proofs` reads them, and
paths are relative to the repo root:

```tla
\* Guards: backend/crates/app/src/payment.rs
\* Mutant: models/Payment/Payment.tla: `/\ attempt = held[s]` -> `/\ TRUE`
\* Omits: backend/crates/app/src/payment.rs::refund (a refund starts after the payment ended)
```

`Guards:` names the code the model describes and `Mutant:` a change that must break it, whose old text
occurs once in its file. `Omits:` names a function of the protocol that the model leaves out, with the
reason. Another module in the directory that declares variables needs its own header. Baukit's
`docs/verification.md` describes the optional lines.

Other `.cfg` files are kept for reference and not run. Each config uses small constants so TLC
finishes in seconds.

## Running

```sh
baukit models check                # every model; does nothing while this README is alone here
baukit models check Payment        # one model
baukit models trace                # golden traces
baukit models trace --collect .traces
baukit models verify               # event names, paired tests, their traces and the golden traces
baukit models verify --mutants     # the bug each paired test declares must be rejected
```

Every model with a trace spec needs an entry in `verify.toml`. Its test drives the production code and
writes the trace into `$BAUKIT_TRACE_DIR/<Name>/`:

```toml
[[paired]]
model = "Payment"
command = ["cargo", "test", "--manifest-path", "backend/Cargo.toml", "--test", "integration", "payment_trace", "--", "--include-ignored"]
mutant = { file = "backend/crates/app/src/payment.rs", old = "AND attempt = $2", new = "" }
```

`docs/guide/cli.md` in baukit describes every key.

The CLI installs the TLC jar Baukit pins, checked by sha256, into `.tools/bin` (or
`$BAUKIT_TOOLS_DIR/bin`) and needs Java 11 or later. `TLA2TOOLS_JAR` points it at another jar.
A model may also declare an inductive invariant, `IndInv ==`, next to `CInit` (the constants),
`IndInit` (every typed state that satisfies `IndInv`), `Safety` and `IndInitIsEmpty` (a predicate
some `IndInit` state violates). `scripts/models-inductive.sh` describes each.
TLC checks only the small instance, while Apalache proves for any state that `IndInv` holds after
`Init`, survives every `Next` step and implies `Safety`. `sh scripts/models-inductive.sh` runs those
checks for each model that declares `IndInv` and does nothing otherwise. On first use it
downloads the Apalache 0.63.0 jar, checked by sha256, into `.tools/bin` and needs Java 17 or
later. `APALACHE_JAR` points it at another jar.

`BaukitTrace.tla`, the trace converter and the specs of Baukit's own models are built into the CLI, so do
not copy them here.
