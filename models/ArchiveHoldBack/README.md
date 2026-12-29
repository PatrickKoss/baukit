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

## Not covered

- More chains that always fail than all attempts of a day try, which is 15 in the code. When they are the oldest ones, they
  use up every attempt and the others wait. The age of the oldest entry then raises `BaukitAuditArchiveOverdue`.
- The time limit of a call, and errors of the database, which hold back a chain but do not count as failures of the store.
- The verification, which uses the same count and puts chains that it could not read last. `service_tests.rs` covers it.
- Traces. `service_tests.rs` runs the cases against PostgreSQL.
