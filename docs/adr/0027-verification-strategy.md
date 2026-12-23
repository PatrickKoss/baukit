# ADR 0027: Each property class gets one verification tool, and every tool runs as a gate step

## Status

Amended 2026-12-11.

## Context

Example-based tests check the inputs someone thought of. Baukit has code where
the bug sits outside those inputs: IP and address classifiers, clock and window
arithmetic, decoders of untrusted bytes, and protocols that span transactions,
workers, tabs or devices. A unit test sees one interleaving of a protocol, and
a fuzzer cannot prove an arithmetic bound.

Every formal tool also costs something to write and to run. Picking a tool per
finding would leave a mix nobody maintains. Baukit picks the tool by the class
of property instead, and a proof that no gate runs does not count.

## Decision

| Property class | Tool | Where it lives | Gate step |
|---|---|---|---|
| A pure kernel holds for every input within stated bounds, with no panic or overflow | Kani | `#[kani::proof]` harnesses under `cfg(kani)` in the crate that owns the kernel | `kani` |
| A kernel holds over traces of any length | Verus, on a twin of the production kernel | `rust/verus`, linked to production by `rust/verus/equivalence` | `verus` |
| A protocol invariant holds over every interleaving | TLA+ checked by TLC | `models/<Name>/` | `models` |
| An invariant holds for any trace length | Apalache, proving the invariant inductive | `IndInv` in `models/<Name>/<Name>.tla`, run by `models/apalache.sh` | `models-inductive` |
| A declarative policy admits no forbidden request | Z3, on an encoding of the policy and the objects it governs | `deploy/platform/lint/policy-smt` | `policy-smt` |
| A store or cache with I/O matches a reference on random inputs | proptest | crate `tests/` | `rust-tests` |
| A TypeScript lifecycle or client holds on random inputs and async interleavings | fast-check | `*.property.test.ts` in the package | `ts-check` |
| A decoder of untrusted bytes never panics | cargo-fuzz | `rust/fuzz/fuzz_targets` | `fuzz` |
| Two implementations agree on every case | Generated differential vectors | `fixtures/**/generated-v1.json` from `scripts/vector-generators.toml` | `vectors` |
| The router a product runs has the right layers | Conformance helpers | `baukit-test`, such as `assert_auth_router_conformance` and `assert_ops_router_conformance` | `rust-tests`, fixture steps |
| A code pattern never appears | Static rules | `lint/ast-grep/rules`, run by `baukit check` | `baukit-check` |

Kernels that Kani or Verus check take every input as an argument: no clock
read, no I/O, no lock. Crates keep them in small pure modules, for example
`baukit-ratelimit/src/kernels/` and `baukit-jobs/src/lease.rs`, and the
production code calls them.

Verus runs on twins in `rust/verus`, outside the main workspace, so its
pre-release proc macros stay out of `rust/Cargo.lock`. Each twin uses the
production integer types. Proptests and Kani harnesses in
`rust/verus/equivalence` tie each twin to its production kernel.

A model's `<Name>.cfg` describes the fixed design and must pass. A
`<Name>*_current.cfg` reproduces a bug in the old code and must still report a
violation, which shows the model can see that bug.

A model's trace spec and production telemetry read the same steps. `trace_event!` and
`protocol_event!` in `baukit-trace` add a `baukit.protocol` span event to the current span in every
build, with the model, the node and the event name, and only states and counts as fields. The job
queue, browser sessions, sync pulls, erasure sagas, suite links and membership caches emit them.
The NDJSON sinks that feed `models/trace-check.sh` stay test-only: they exist only with the
`trace-validation` feature, and `baukit check trace-build` fails a `Dockerfile` or workflow that
sets `BAUKIT_TRACE_VALIDATION` to turn it on.
A production trace keeps its protocol events only when the sampler keeps the span, under the
sampling contract in [ADR 0029](0029-observability-contract.md). No check reads production traces
as a proof; they show which step a failed request reached.

A proof only shows the code matches its spec, and Kani only within its
harness bounds. Each harness states its bounds in a `Bounds:` line of its doc
comment. A proven kernel still needs a test through the real wiring.

Every harness, twin, fuzz target and property test that claims a plan id names
the production function it checks in a `Guards:` line, and at least one change
to that function it must catch in a `Mutant:` line. The grammar is in
[verification targets](../verification.md#proof-headers).

TLA+ models and SMT checks carry the same lines under an `M-` or `S-` plan id,
with repo paths in place of function paths.

TLC checks a model only up to its constants. Apalache shows that `IndInv`
holds in the initial states and is kept by every step, so it holds at any
depth. A model whose invariant needs that proof states `IndInv`. The SMT checks
read the committed YAML and the Rust address tables, so a changed policy or a
new role is checked as written. A check pins the policies it encodes by hash,
and a changed policy fails it until the encoding is updated.

The current list of harnesses, twins and models with their bounds is in
[verification targets](../verification.md) and [`models/README.md`](../../models/README.md).

### Products

Products pick tools from the same table, for their critical kernels only. A
product has at most 8 Kani harnesses, 2 Verus twins, 6 fuzz targets and 2 TLA+
models. A product may raise a cap in `[proofs.caps]` of `baukit.toml` with a
`reason` that names the threat the extra proof covers. `baukit check proofs`
counts every bundled TLA+ module that declares its own state as one model.
A model that baukit ships, such as `baukit:Lease`, does not count.

The PR proof lane of a product stays under 5 minutes: 60 seconds per Kani
harness and 20 to 30 seconds per fuzz target. Longer runs are nightly. Most
product properties end up as property tests and fuzz targets, and "no proof
needed, because ..." in the product's threat model is a valid answer.

## Enforced by

- The `kani` and `verus` steps run `scripts/list-proofs.py --check`, which fails
  when a harness has no `Bounds:` line, when a proof has no `Guards:` or
  `Mutant:` line, or when one of them no longer matches the code.
- The `kani` step runs `cargo kani` on every crate with
  `cfg(kani)` code and fails when a crate verifies fewer harnesses than it
  lists.
- The `verus` step runs `cargo verus verify` on `rust/verus`, the equivalence
  proptests and the equivalence Kani harnesses.
- The `models` step runs `models/check.sh`, which fails when a fixed config
  finds a violation or a `_current` config finds none.
- The `models-inductive` step runs `models/apalache.sh`. It fails when an
  `IndInv` is not inductive or does not imply the safety invariant, when the
  inductive initial states are empty, or when a weakened `IndInv` still passes.
- The `policy-smt` step runs the Z3 checks and their known-bad fixtures. It
  fails when a query is satisfiable, that is when a role or policy admits a
  forbidden request.
- The `vectors` step runs `scripts/regenerate-vectors.py --check`.
- The `fuzz` step runs every target through `scripts/fuzz.sh` for 30
  seconds, or for its seconds in `rust/fuzz/budgets.txt`: 20 for targets that
  plateau early.
- `baukit check proofs` enforces the product caps, the headers, and that each
  Kani harness calls the function it guards. Baukit and every product run it.
- The `kani` step in a strict product's gate stops a harness after 60 seconds.

Nothing checks that a new kernel, protocol or decoder gets the tool its class
calls for. Review catches that, or nobody does.

## Consequences

Maintainers know which tool to reach for and what it proves. Formal steps add
pinned toolchains (Kani, Verus, a TLA+ jar from `deploy/tools.toml`) and run
time, so the gate selects them by changed paths. A twin can drift from
production in ways the equivalence tests miss, and a model can drift from the
code it abstracts. Creusot is not used: it covers the same ground as Verus
here with less tooling.

Rejected tools:

- Lean and Rocq: a proof assistant proves more, but every lemma is written by
  hand and the proofs sit apart from the Rust. Verus proves the kernels baukit
  has at a fraction of that cost.
- Aeneas: it translates Rust to Lean, so it brings the Lean cost, and it
  handles a smaller part of Rust than Verus.
- TLAPS: hand-written TLA+ proofs. Apalache proves the same inductive
  invariants with a solver and no proof script.
- hax: it extracts Rust to F* or Rocq for cryptographic code. Baukit uses
  audited crates for cryptography and has no such kernel to prove.

Revisit this choice when baukit adopts a central authorization policy language,
such as Cedar, whose analysis wants its own SMT encoding or proof tool, or when
a kernel needs a property Verus cannot express.

## History

- 2026-11-07, `09a6847c`: fuzz targets and property tests added.
- 2026-11-25, `44eba6a4`: the tool-per-property choice was written down in the
  correctness and verification plan.
- 2026-11-25, `7762749e`: TLA+ models M-01 to M-08 and `models/check.sh` added.
- 2026-11-25, `3768457c`: Verus twins of the HLC and token bucket added.
- 2026-11-25, `fe8d215f`: `kani`, `models`, `verus`, `migrations`, `workflows`
  and `vectors` became gate steps.
- 2026-12-04: products follow the same table within caps, and proofs carry
  `Guards:` and `Mutant:` lines.
- 2026-12-11: protocol events reach production traces as span events in every build;
  the NDJSON sinks stay test-only, and sampling follows ADR 0029.
- 2026-12-11: Apalache proves the JobLease and SyncPull invariants inductive,
  Z3 checks the platform RBAC and egress policies, models and SMT checks carry
  proof headers, and products may raise the caps with a reason.
