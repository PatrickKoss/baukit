---
name: baukit-model
description: Write a TLA+ model of a protocol a Baukit product adds, with its `_current.cfg`, trace spec, golden traces and emission points. Use when a flow spans transactions, processes or devices and retries, when `docs/threat-model.md` lists a protocol as a candidate, or when `baukit models check` or `baukit models trace` fails.
---

# Model a product protocol

The output is `models/<Name>/` and a row in `models/README.md`, which also holds the file naming rules. Do not model job leases, sync pull, erasure or suite delivery. Baukit models those, and `baukit models trace --collect` checks a product's traces of them without any file in the product.

The worked example is JobLease, the lease protocol of `baukit-jobs`. Read it in the Baukit checkout the product pins, under `models/JobLease/`.

## 1. Pick the state and the actions

Read the SQL and the handlers first. Keep a column only when some statement's `WHERE` or a property reads it. One action stands for one atomic step, so one transaction or one statement. Add an action for each thing the world does on its own: a timeout, a crash, a redelivery.

JobLease keeps one `job_outbox` row (`status`, `attempts`, `lockedBy`, `leaseLive`, `cancelReq`) and, per runner slot, the attempt it runs. `Claim(s)` is the claim statement. `Expire` is time passing `locked_until`, which no code performs. Two slots share worker id `w1`, because that is where the bug hid.

Name the code in the header of `<Name>.tla`. `baukit check proofs` fails without a `Guards:` and a `Mutant:` line:

```tla
\* Guards: backend/crates/app/src/payment.rs
\* Mutant: models/Payment/Payment.tla: `/\ attempt = held[s]` -> `/\ TRUE`
\* Omits: backend/crates/app/src/payment.rs::refund (a refund starts after the payment ended)
```

Write one `Omits:` line for each function that writes the same state and has no action in the model. The reason says why the property holds without it. If you can't write that reason, the function needs an action. The old text of a `Mutant:` line occurs once in its file. It breaks a property under `<Name>.cfg`. If only another config shows that, end the line with `with <Config>`. A second module in the directory that declares variables needs a header of its own.

## 2. Write the property before the fix

State what must never happen, over the variables. JobLease records every owned write in `writes`:

```tla
WriteByLatestAttempt == \A w \in writes : w.attempt = w.latest
```

## 3. Make the model find the bug

Put a `Design` constant where today's code and the fixed design differ:

```tla
Owns(s) ==
    /\ status = "running"
    /\ lockedBy = WorkerOf[s]
    /\ leaseLive
    /\ Design = "fixed" => attempts = held[s]
```

`JobLease.cfg` sets `Design = "fixed"` and must pass. `JobLease_current.cfg` sets `Design = "current"` and must report a violation: slot s1 stalls past its lease, s2 reclaims the job under the same worker id, and s1 completes it. Keep `_current.cfg` after the code is fixed. It proves the model can see the bug. If the code never had a bug, remove one guard the protocol depends on and use that as `current`.

Use small constants, so TLC finishes in seconds. Then run:

```sh
baukit models check JobLease
```

When the fixed config fails, read the counterexample step by step against the code. Either the code has that bug, or an action allows something the code cannot do. Fix whichever is wrong, and never drop the property.

## 4. Write the trace spec

A model only describes the code until a trace of the real code replays in it. `JobLeaseTrace.tla` extends the model, declares the keys each event may log, and maps each event to its action:

```tla
EXTENDS JobLease
VARIABLE l

TraceSchema ==
    [Claim |-> [args |-> {"attempt", "worker"}, state |-> {"attempt", "status"}]]

INSTANCE BaukitTrace WITH traceVars <- vars, Schema <- TraceSchema
ASSUME TraceSchemaValid

IsClaim ==
    /\ IsEvent("Claim")
    /\ \E s \in Slots :
        /\ WorkerOf[s] = logline.args.worker
        /\ Claim(s)
        /\ attempts' = logline.args.attempt
    /\ Logged(logline.state, "status", status')

TraceNext == Silent(Expire) \/ IsClaim
TraceInit == Init /\ TraceCursorInit
TraceSpec == TraceInit /\ [][TraceNext]_<<vars, l>>
```

Every `args` and `state` key of an event is required, and a line without one is invalid. `Logged` compares a key only when the line has it, so a missing key would check nothing. When the code cannot log a state key on every line, list it in a third set, `optional |-> {"locked_by"}`, and say when it must be there: `logline.args.owned => HasKeys(logline.state, {"locked_by"})`.

An action nothing logs, such as `Expire`, goes in `Silent`. Keep those few, because each one can explain away a bad trace. Copy the last three lines of `JobLeaseTrace.cfg` (`TraceProgress`, `TraceIncomplete`, `CHECK_DEADLOCK`) and the constants of the fixed config. `BaukitTrace.tla` is built into the CLI.

The model covers one row, but a real trace mixes many. `JobLeaseTrace.project` holds `job`, so each job's lines are checked on their own. Split this way only when no statement couples two rows.

## 5. Emit the events

Add `baukit-trace` as an optional dependency of the product crate and a feature `trace-validation = ["dep:baukit-trace", "baukit-trace/trace-validation"]`, and add that feature to the `trace-validation` list of the `-bin` crate. A release build must not contain it, and `baukit check trace-build` enforces that.

Emit from the row the statement returned (`RETURNING`), never from a second read:

```rust
#[cfg(feature = "trace-validation")]
baukit_trace::trace_event!(sink, model: "Payment", node: "api", event: "Charge",
    args: { order: order_id },
    state: { status: "charged" });
```

`sink` is a `SelectedTraceSink::from_env(TraceRun::new("api", 0)?)`, which writes nothing unless `BAUKIT_TRACE_DIR` is set.

When several processes write one protocol, enable the `postgres` feature and write the line in the transaction of the change with `baukit_trace::database`. A line then commits or rolls back with its row and takes its order from the shared sequence. `rust/crates/baukit-jobs/src/store/trace/enabled.rs` shows this.

Log refused writes too. JobLease logs `Complete` with `owned: false` when the lease predicate matched no row.

## 6. Keep golden traces

Save one real trace that covers the normal path in `models/<Name>/traces/`, and one with a fault, named `*_rejected_at_<N>.ndjson` after the first line the model must refuse. `stale_attempt_completes_rejected_at_3.ndjson` is the JobLease bug as a trace. Without a rejected trace, a trace spec that accepts everything looks fine.

```sh
baukit models trace                       # golden traces
baukit models trace --collect .traces     # traces of a run
```

Declare the paired test in `models/verify.toml`, with the bug it should catch:

```toml
[[paired]]
model = "Payment"
command = ["cargo", "test", "--manifest-path", "backend/Cargo.toml", "--test", "integration", "payment_trace", "--", "--include-ignored"]
mutant = { file = "backend/crates/app/src/payment.rs", old = "AND attempt = $2", new = "" }
```

`baukit models verify` then runs the test and checks its traces, the golden traces and the event names. `baukit models verify --mutants` first checks the traces of the unchanged code, then plants the bug in a copy of the repository and expects a rejected trace. An `invalid` trace is an error: the bug damaged the recording, so plant one that leaves the logged lines complete.

## 7. Prove the invariant inductive with Apalache

TLC checks every state up to its constants. Apalache can prove that a safety property holds for traces of any length, if you find an inductive invariant: a predicate that holds initially, survives every step, and implies the property. Baukit proves JobLease and SyncPull this way with `models/apalache.sh` (gate step `models-inductive`); read their `IndInv` blocks first.

Define, in `<Name>.tla`:

| Name | What it is |
|---|---|
| `CInit` | the constants, as in `<Name>.cfg` |
| `IndInv` | the type invariant, the safety property and the lemmas that make them inductive |
| `IndInit` | every typed state that satisfies `IndInv` |
| `Safety` | the invariants of `<Name>.cfg` |
| `IndInitIsEmpty` | a predicate some `IndInit` state violates, so the proof is not about an empty set |
| `IndInvWeakened`, `IndInitWeakened` | optional: `IndInv` with one lemma dropped, which must fail |

Then run four checks with the Apalache jar at the version `deploy/tools.toml` in the Baukit checkout pins:

```sh
java -jar apalache.jar check --cinit=CInit --init=Init --inv=IndInv --length=0 <Name>.tla
java -jar apalache.jar check --cinit=CInit --init=IndInit --next=Next --inv=IndInv --length=1 <Name>.tla
java -jar apalache.jar check --cinit=CInit --init=IndInit --inv=Safety --length=0 <Name>.tla
java -jar apalache.jar check --cinit=CInit --init=IndInit --inv=IndInitIsEmpty --length=0 <Name>.tla
```

The first three must pass and the last must report a violation. Product gates have no step for this yet, so run them by hand and record the commands in `models/<Name>/README.md`.

When consecution fails, Apalache prints a state that satisfies `IndInv` and a step that breaks it. Either the state is unreachable, so add the lemma that rules it out to `IndInv`, or it is reachable, so TLC missed a bug at its constants. Rerun TLC with that state in mind before you add a lemma. Each lemma names the code fact it encodes, such as "a running row has an owner".

## 8. Keep the model in sync with the code

The model guards the files in its `Guards:` header and the files that emit its trace events. Code moves on without failing any model test, so check after every change to them:

```sh
baukit models stale
```

It lists, per model and per SMT check, the commits since its `Synced:` sha that touched those files. It always exits 0. For each listed commit, read the diff and decide which case it is:

1. It leaves the model true: a rename, a log line, a refactor that keeps every statement's effect.
2. The model now describes old code: a new column, a changed `WHERE`, a new step. Update the model from the code before you rerun anything.
3. It changes the promise on purpose: the property itself must change. Cite the evidence (an ADR, an issue, a threat-model row) in the model's README.
4. It may break the promise. Treat it as a bug until the model says otherwise.

Then:

- Run `baukit models check <Name>` and `baukit models trace`, and the Apalache checks if the model has them.
- After a pass, show that the model still sees the new code: apply a mutant to the new code (the `Mutant:` header, or a fresh one on the lines the commit changed) and see the paired test or trace check fail. Restore the code.
- When the model fails, replay the counterexample against the code step by step. If every step can happen in the code, it is a code bug, not drift: fix the code and keep the property.
- Move `Synced:` to the commit you checked only after all of that passes. Never move it to make `baukit models stale` quiet.

## 9. Finish

- `baukit models check` and `baukit models verify` pass. A strict product runs them as the gate steps `models` and `model-traces`.
- `baukit models verify --mutants` reports the declared bug as rejected.
- `baukit check proofs` passes: the header names real files and functions.
- `models/<Name>/README.md` maps each action to a function and each event to where the code emits it.
- `models/README.md` has the row, and the protocol's row in `docs/threat-model.md` says `modelled`.
