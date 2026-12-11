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
| `<Name>/<Name>Trace.project` | optional: the `args` key that splits a trace per entity, such as `job` | |
| `<Name>/traces/*.ndjson` | golden traces | accepted |
| `<Name>/traces/*_rejected_at_<N>.ndjson` | golden traces the spec must refuse | rejected, line N first unmatched |
| `<Name>/traces/*_invalid_at_<N>.ndjson` | golden traces with a schema error | invalid at line N |

Other `.cfg` files are kept for reference and not run. Each config uses small constants so TLC
finishes in seconds.

## Running

```sh
baukit models check                # every model; does nothing while this README is alone here
baukit models check Payment        # one model
baukit models trace                # golden traces
baukit models trace --collect .traces
```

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
