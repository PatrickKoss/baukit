# M-25 ArchiveHoldBack

The archive job takes the chains that are due, the oldest first. A chain whose objects the store refuses is always the oldest,
so a job that ends with the first error never gets to the others. A job that tries all of them runs into the timeout of each
one when the store is down.

The code is `rust/crates/baukit-audit/src/archive_job/service.rs` and `partial.rs`.

| Model | Implementation |
|---|---|
| `Fail`, `held` | an error of one chain, and `not_before`, which keeps the chain back for a day |
| `inRow`, `Limit` | `StoreFailures`, which ends a call after three failures of a store without a success between them |
| `attempt`, `Attempts` | the attempts of one daily job |
| `NextDay` | the day is over and every chain is due again |

`GoodChainsLeave` says that every chain that the store takes gets archived. `FewFailuresInARow` limits the failures that one
run waits for.

| Config | Verdict |
|---|---|
| `ArchiveHoldBack` | three of five chains always fail, the other two leave. Passes |
| `ArchiveHoldBack_store_down_fixed` | the store fails for every chain. Passes |
| `ArchiveHoldBack_stop_at_error_current` | the first error ends the run, and no other chain leaves |
| `ArchiveHoldBack_try_all_current` | a run waits for a failure of every chain |

## Trace validation

`ArchiveHoldBackTrace.tla` checks the trace of the daily runs over seven chains. The test
`archive_job/service/trace_tests.rs` runs the job twice a day for three days against PostgreSQL, with a store that always
refuses some of the chains. `chain` is the age rank of a chain, 1 is the oldest.

| Event | When `archive_chains_partly` logs it | Line |
|---|---|---|
| `Start` | the run holds the claim of the store | |
| `Archive` | the entries of a chain are archived | args `chain` |
| `Fail` | the store failed for a chain, and the chain waits | args `chain`, state `ends`: whether the run stops here |
| `NothingDue` | no chain is due | |
| `NextDay` | the test ends the day: it makes every chain due again | |

No step is silent. The trace spec takes every chain with a `Fail` line as one that always fails, so a chain that fails once
and then leaves is rejected.

Golden traces in `traces/`:

- `old_bad_chains_end_a_run`: the three oldest chains end the first run, and the second one gets to the others.
- `success_resets_the_count`: two failures, a success and two more failures do not end the run.
- The `_rejected_at_` traces go on after three failures in a row, stop at the first one, take a chain again on the day it
  failed, and skip the oldest chain.
- `misspelled_state_key_invalid_at_2`: the schema refuses it.

## Not covered

- More chains that always fail than all attempts of a day try, which is 15 in the code. When they are the oldest ones, they
  use up every attempt and the others wait. The age of the oldest entry then raises `BaukitAuditArchiveOverdue`.
- The time limit of a call, and errors of the database, which hold back a chain but do not count as failures of the store.
- The verification, which uses the same count and puts chains that it could not read last. `service_tests.rs` covers it.
