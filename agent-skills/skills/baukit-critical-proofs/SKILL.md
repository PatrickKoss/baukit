---
name: baukit-critical-proofs
description: Choose the few functions in a Baukit product that deserve a proof, and write it with proptest, cargo-fuzz, Kani, Verus or TLA+, with a header and a mutant that shows the proof catches a bug. Use when adding or changing money or quota arithmetic, authorization decisions, state machines, idempotency keys, parsers of untrusted bytes, token or signature handling, or erasure, and when a `baukit check proofs` finding needs a fix.
---

# Prove the critical code of a Baukit product

Prove only functions where a bug is silent and expensive. Most products end up with a few property tests and fuzz targets, one or two Kani harnesses and no Verus. "No proof needed, because ..." is a valid result.

Related skills:

- `baukit-threat-model` writes the rows a proof belongs to.
- `baukit-security-testing` has the fuzz target layout, proptest patterns and the cross-tenant tests.
- `baukit-model` covers protocols that span transactions, processes or devices.

Read `docs/threat-model.md`, the domain crate and the existing proofs first. `python3 "$BAUKIT_ROOT/scripts/list-proofs.py" --root backend` lists the Kani harnesses. Find the rest with `grep -rn "proptest!" backend` and in `backend/fuzz/fuzz_targets`.

## 1. Select candidates

Apply these steps in order and write down why each candidate stays or goes.

1. List code of these kinds only: money and quota arithmetic, authorization and tenant-isolation decisions, state machines and idempotency keys, parsers of untrusted bytes, token and signature handling, ordering across processes, and erasure completeness.
2. Keep a candidate only if a wrong answer is silent and costly: lost money, a cross-tenant read, a double apply, a panic an attacker can trigger, data that survives erasure. Drop it if a few example tests would cover every case. An existing property test is a reason to check or widen that test, not to drop the candidate.
3. Check that a pure kernel can be extracted: plain inputs, no clock read, no I/O, no lock. Constants and embedded limits are fine. If not, do the refactor first.
4. Pick the cheapest tool that covers the risk. A kernel can match two rows: proptest for the rule over a sequence of calls, Kani for overflow in one step.

| Code | Tool |
|---|---|
| Rules, quotas, idempotency, state transitions | proptest on the kernel against an oracle or a round trip, with strategies that favor the edges |
| Parsers of untrusted bytes, token decoding | cargo-fuzz target in `backend/fuzz` |
| Integer arithmetic on money or quotas, panic freedom within bounds | Kani harness with a `Bounds:` line |
| Small loop-free kernel that must hold over traces of any length | Verus twin plus an equivalence crate, as a last resort |
| Protocol across transactions, processes or devices | TLA+ model and trace validation, with `baukit-model` |
| Access policy over every request and every object it admits: RBAC, admission or egress rules | SMT check with Z3, like `deploy/platform/lint/policy-smt/check.py` (S-01, RBAC) and `egress.py` (S-02) in the Baukit checkout: encode the policy, ask for a counterexample, pin the policy's hash, and keep a known-bad fixture that must fail |
| Tenant isolation in SQL | no proof; the second-principal denial test from `baukit-security-testing` covers it |

Never on the list: CRUD handlers, DTO mapping, adapters, config loading, UI components, and code that only calls a Baukit kernel. A parser of untrusted bytes counts as a parser wherever it lives, including in an adapter or in vendored code. Baukit already proves the kernels of `baukit-ratelimit`, `-sync`, `-auth`, `-jobs` and `-egress`.

A product has at most 8 Kani harnesses, 2 Verus twins, 6 fuzz targets and 2 TLA+ models. `baukit check proofs` fails above that. `[proofs.caps]` in `baukit.toml` raises a cap only together with a `reason` that says why the product needs more (see the manifest guide). At the cap, replace the least valuable proof before you raise it.

## 2. Extract the kernel

Move the decision into a small function in the domain crate. Pass the clock, the stored row and the limits as arguments. The production path must call this function. A proof of a copy proves nothing, and `baukit check proofs` fails on a Kani harness that does not call the function it guards.

```rust
pub fn quota_after(used: u64, limit: u64, cost: u64) -> Option<u64> {
    let free = limit.checked_sub(used)?;
    (cost <= free).then(|| used + cost)
}
```

## 3. Write the property with its header

State the property without repeating the implementation. Give every proof an id: `K-` for Kani, `P-` for a property test, `F-` for a fuzz target, `V-` for Verus. Ids are never reused. A Kani harness always needs the header. Any other proof needs it once it claims an id, so existing property tests and fuzz targets without an id can stay as they are.

```rust
#[cfg(kani)]
mod proofs {
    use super::*;

    /// K-02: usage never passes the limit, and every cost that fits is admitted.
    /// Bounds: none, loop-free code over every `u64`.
    /// Guards: notes_domain::quota::quota_after
    /// Mutant: crates/notes-domain/src/quota.rs: `cost <= free` -> `cost < free`
    #[kani::proof]
    fn quota_admits_exactly_what_fits() {
        let (used, limit, cost): (u64, u64, u64) = kani::any();
        let after = quota_after(used, limit, cost);
        kani::cover!(after.is_some());
        kani::cover!(after.is_none());
        let wanted = u128::from(used) + u128::from(cost);
        assert!(after.map(u128::from) == (wanted <= u128::from(limit)).then_some(wanted));
    }
}
```

- `Guards:` is the path where the function is defined, not a re-export.
- `Mutant:` names one change to a guarded function that the proof must catch. The old text occurs exactly once in the guarded functions of that file. The path is relative to `backend/`.
- Each Kani harness needs a `kani::cover!` on the cases it is about. Otherwise a `kani::assume` can rule out every input and the proof still passes.
- A fuzz target puts the header in the `//!` docs of its file.
- `docs/verification.md` in the Baukit checkout has the full grammar.

Products from before the Kani scaffold copy the `kani` step and `.github/workflows/nightly.yml` from a fresh strict render (see `baukit-upgrade`), and add `unexpected_cfgs = { level = "warn", check-cfg = ['cfg(kani)'] }` to `[workspace.lints.rust]`.

## 4. Show that the proof bites

Apply the `Mutant:` change by hand, run the proof, see it fail, and revert the change. If it passes, the property is too weak. The nightly workflow of the strict profile repeats this for every declared mutant with `sh scripts/quality-gate.sh --step proof-mutants`.

## 5. Register it in the gate

- Kani: the strict gate finds crates with `cfg(kani)` by itself. Each harness has 60 seconds, so shrink the input types or the bounds before you ask for more. A product without the strict profile adds `cargo kani` to its CI. `baukit check proofs` fails when there are harnesses and no such line.
- Fuzz: a target runs for 30 seconds. Add `<target> 20` to `backend/fuzz/budgets.txt` when it stops finding new coverage early.
- Property tests run with `cargo test`.
- Put the id in the "Proved by" column of its `docs/threat-model.md` row. Add the column before "Status" if the table lacks it.

Keep the proofs in the pull request gate under 5 minutes together. Longer runs belong in `.github/workflows/nightly.yml`.

## Verus

There is no Verus scaffold for products. Use it only when the property must hold over traces of any length, the kernel is small and has no loops, and proptest plus Kani leave a gap that the threat model names. Copy the layout of `rust/verus` in the Baukit checkout:

```text
backend/verus/Cargo.toml                 own workspace, pinned vstd
backend/verus/src/quota.rs               the twin, in a verus! block, with the production integer types
backend/verus/equivalence/Cargo.toml     own workspace, depends on the twin and the product crate
backend/verus/equivalence/src/quota.rs   proptests and Kani harnesses: twin(x) == production(x)
```

Verus proves the twin, not the production code, so the equivalence crate is mandatory. The twin's proof and one equivalence proof carry the same `V-` id, and `baukit check proofs` fails when the second one is missing. Add both to the gate yourself. `rust/verus/src/bucket.rs` and `rust/verus/equivalence/src/bucket.rs` are the smallest pair to read.

## Verify

```sh
baukit check proofs --root .
cargo test --manifest-path backend/Cargo.toml -p <crate>
sh scripts/quality-gate.sh --step kani
```

Then report the candidates, the reason each one stayed or went, and for each new proof its id, tool and the mutant you saw it catch.

## Do not

- wrap a Baukit kernel in a product proof;
- copy the production expression into the assertion;
- narrow a strategy or add an assumption to make a proof pass;
- delete a failing proof or its header; fix the code or the property;
- name a mutant the compiler or another test already rejects.
