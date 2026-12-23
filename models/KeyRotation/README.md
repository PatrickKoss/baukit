# M-09 KeyRotation

One ring of data keys in PostgreSQL. Each key row is `prepared`, `active`, `retiring` or deleted. Instances
cache the keys, any of them may run the rotation loop under the ring's row lock, writers pause between
choosing a key and storing a row, and any instance can crash at any point.

The model came before the code in `rust/crates/baukit-credential-vault/src/managed`. This page lists the
transactions the code must use for the model to apply.

## What the wait before activation buys

A new key stays `prepared` for 5 minutes while instances refresh their caches every 60 seconds. The
configs answer whether safety depends on that:

| A cache miss reads the database | Wait before activation | Caches refresh within the wait | Every instance opens every row | Every cache holds the active key |
|---|---|---|---|---|
| yes | yes | no guarantee | holds | fails |
| yes | no | any | holds | fails |
| yes | yes | yes | holds | holds |
| no | yes | yes | holds | holds |
| no | no | yes | fails | fails |
| no | yes | no guarantee | fails | fails |

- **Sealed rows.** When a cache miss reads the key table, activating at once is safe. The wait only saves
  each instance one extra query after an activation. A rotation on demand may skip it.
- **Without the read on a miss** the wait protects nothing on its own. An instance that stalls or fails to
  refresh for 5 minutes cannot open new rows. The read on a miss is therefore required and the wait
  optional, not the other way round.
- **Keyed hashes are different.** A lookup by hash has no cache miss. An instance that lacks the active key
  computes hashes under its old keys, finds no row and reports "not there". For the erasure fences that
  would let an erased account return. Such a lookup needs `ActiveKeyInEveryCache`, which fails as soon as
  one refresh stalls, with the wait or without it. Code that looks rows up by hash must read the ring's
  key list in the transaction of the lookup and must not trust its cache.

## What maps to what

`keys.rs`, `rotation.rs` and `postgres.rs` are in `rust/crates/baukit-credential-vault/src/managed`.

| Model | Implementation |
|---|---|
| `keyState`, `waited` | a row of the key table: its state, and the age of that state by the database clock |
| `requested` | a flag on the ring's row |
| `rowKey` | the key version column of a row that holds a sealed secret |
| `cache`, `Refresh` | `ManagedKeys::refresh` in `keys.rs`: an instance's copy of the key table, replaced as a whole every 60 seconds |
| `MissReadsDatabase` | `ManagedKeys::keys_for`: an instance that meets an unknown version reads the key table |
| `ChooseKey`, `StoreRow` | `ManagedKeys::store_row`: sealing with the cached active key, then the `INSERT` or `UPDATE`, any time later |
| `Crash` | process death and restart: its transaction rolls back and it starts with a fresh cache |
| `ScheduleRotation` | the active key is older than 90 days and no key is prepared |
| `RequestRotation` | `ManagedKeys::request_rotation` |
| `PassWait` | 5 minutes as `prepared`, or 24 hours as `retiring` |
| `BeginStep` | `PostgresKeyRingStore::begin` in `postgres.rs`: the loop locks the ring's row and reads what to do |
| `CommitPrepare`, `CommitActivate`, `CommitReseal`, `CommitDelete` | the commit of that one step in `rotation.rs` |

The code refuses a request while the flag is set or a key is prepared, and says that a rotation is running.
An accepted request always leads to a key that did not exist at the request. The model also allows a request
while a key is prepared and keeps it, so the code takes a subset of the model's steps.

A step can also end without a commit and without a crash: a database error, or a `KeyChangeLog` or `SealedRows`
that ended the transaction. PostgreSQL releases the ring's row and the next pass reads the ring again. The key
table and the rows are as before the step, so this leads to no state that the model does not reach. When the
product sent `COMMIT` as SQL text, its step is committed, for a reseal with the rows done so far. The pass then
stops as after a `Crash` that follows the commit.

A step whose answer does not arrive within its limit ends the pass too. PostgreSQL rolls its transaction back, or
has committed it when only the answer to `COMMIT` got lost. The next pass locks the ring's row and reads which of
both happened, so neither adds a state.

## Transactions the code must use

Every transaction runs at `READ COMMITTED`. `baukit_key_rings` and `baukit_data_keys` come
from the crate's migration. The sealed tables belong to the product.

Schema:

- `baukit_data_keys` has the primary key `(ring, version)`. A partial unique index on `(ring) WHERE state = 'active'`
  backs `OneActiveKey`.
- Every table with a sealed secret has `FOREIGN KEY (ring, key_version) REFERENCES baukit_data_keys ON DELETE
  RESTRICT`, with both columns `NOT NULL` when a secret is present. It is not deferrable.
- Sealed data that a ring protects lives only in such rows. The foreign key cannot protect a cookie, a queue
  message or a file sealed with a data key.

Instances:

1. **Refresh.** One `SELECT version, state, wrapped_key FROM baukit_data_keys WHERE ring = $1`. Replace the whole
   cache with the result. Two statements could see two states of the ring.
2. **Store.** Seal with the cached active key, then `INSERT` or `UPDATE` the ciphertext and `key_version` in one
   statement. On a foreign key violation, refresh, seal again with the new active key and retry. The caller's
   write must not get lost.
3. **Open.** Read the row. If its version is not cached, read `baukit_data_keys` on the same server that
   returned the row. If the key is gone too, the row was sealed again in between, so read the row
   again. Only a row whose second read still names a missing key is an error. A join that returns the row
   and its wrapped key in one statement needs no second read.
4. **Request.** Lock the ring's row as the rotation loop does. If the flag is set or a key is prepared, change
   nothing. Otherwise `UPDATE baukit_key_rings SET rotation_requested = true WHERE ring = $1`. Do not replace the flag by
   comparing timestamps. `now()` is the start of a transaction, so a request that waited for the ring's lock
   can commit after a key that looks newer.

The rotation loop runs each step in its own transaction:

1. `SELECT ... FROM baukit_key_rings WHERE ring = $1 FOR UPDATE`, as the first statement. Every statement after it
   then sees all earlier steps.
2. Read `baukit_data_keys` and choose one step from what is there now. Keep nothing from an earlier transaction, so a
   crash needs no cleanup. Compare ages with the database clock.
   - **Prepare**, if a rotation is requested or due and no key is prepared. Insert the key with the next
     version and set `rotation_requested = false`.
   - **Activate**, if a key is prepared and has waited. Set the active key to `retiring` and then the prepared
     key to `active`.
   - **Reseal**, if rows are below the active version. `SELECT ... WHERE key_version < $active LIMIT 100 FOR
     UPDATE SKIP LOCKED`, open each, seal it with the active key read in this transaction, and update it.
     Reading the ciphertext without the row lock could overwrite a newer secret.
   - **Delete**, if a key has been `retiring` for 24 hours and no row uses it. A foreign key violation here means
     that a paused writer stored a row after the check. Roll back and let the next run reseal that row.
3. `COMMIT`.

Do not take `FOR UPDATE` on a `baukit_data_keys` row. The foreign key check of an insert holds `FOR KEY SHARE` on it,
so that lock would make the loop and the writers wait for each other.

The first key of a ring is inserted as `active` under the same lock. No row exists yet, and the read on a miss
covers instances that started with an empty cache.

## Properties

- `EveryRowHasItsKey`: every stored row names a key that still exists.
- `EveryInstanceOpensEveryRow`: a writer never stores a row with a key that some running instance cannot
  load. An instance can load a key if its cache holds it, or if a miss reads the database and the key row
  exists. An old cache alone is not a failure.
- `OneActiveKey` and `SomeKeyIsActive`: the ring always has exactly one active key.
- `ActiveKeyInEveryCache`: no instance needs the database to open what the active key seals.
- `RequestActivatesNewKey`, `PreparedKeyIsActivated`, `RetiringKeyIsDeleted` (liveness): a requested rotation
  activates a key made after the request, and every replaced key is deleted.

Liveness assumes weak fairness for each instance's refresh, for each wait and for "some instance begins a step",
and strong fairness for "some instance commits its step". In words: each instance refreshes sooner or later, the loop
keeps running somewhere, and it does not crash in every transaction it begins. Writers, requests and crashes
have no fairness. The code meets the strong fairness only if PostgreSQL ends the transaction of a loop that
hangs, so the loop needs `idle_in_transaction_session_timeout` and a statement timeout.

## Configs

No code had this protocol when the model was written. A `_current` config describes a design that was rejected,
not today's code.

| Config | Expect |
|---|---|
| `KeyRotation.cfg` | pass: safety with caches of any age |
| `KeyRotation_liveness_fixed.cfg` | pass: rotations finish |
| `KeyRotation_early_activation_fixed.cfg` | pass: safety without the wait |
| `KeyRotation_cache_only_fixed.cfg` | pass: no read on a miss, every cache refreshes within each wait |
| `KeyRotation_no_foreign_key_current.cfg` | violation of `EveryRowHasItsKey` |
| `KeyRotation_early_activation_current.cfg` | violation of `ActiveKeyInEveryCache` |
| `KeyRotation_early_cache_only_current.cfg` | violation of `EveryInstanceOpensEveryRow` |
| `KeyRotation_stalled_cache_only_current.cfg` | violation of `EveryInstanceOpensEveryRow` |

All use two instances and three versions, which allows a second rotation to overlap the first. The safety configs use
two rows and take about 2 seconds each. The liveness config uses one row and takes 10 to 25 seconds with 4
workers, depending on the load. The main config reaches 138366 distinct states.

## Counterexamples

Without the foreign key: instance i1 chooses version 1 and its writer pauses. The loop prepares and activates
version 2, the 24 hours pass, and it finds no row with version 1. The writer stores its row with version 1.
The loop deletes version 1, and nothing can open the row.

Early activation without a read on a miss: the loop prepares version 2 and activates it at once. Instance i1
refreshes, seals a row with version 2 and stores it. Instance i2 still holds only version 1 and cannot open it.

The wait without a read on a miss: the same trace, but i2 misses every refresh during the 5 minutes.

## Not modeled

- Wrapping by the root key and its rotation. The loop wraps every key again that only the previous root key opens,
  and sets `root_key_since` of the ring in the same transaction, under the same lock. Neither the version nor the
  state of a key changes.
- Rows that fail to open during the reseal. Such a row keeps its key alive, so the rotation never ends. An alert
  has to report it.
- A ring that cannot reseal, such as the erasure hash keys. The safety properties hold for it, because they assume
  nothing about the reseal. `RetiringKeyIsDeleted` then depends on the rows going away.
- Two rows for one subject under two hash versions. `baukit-erasure` prevents them with a lock that does not depend
  on the key, and `tests/key_rotation.rs` checks it.

## Trace validation

`KeyRotationTrace.tla` checks the trace of one ring. `node` is the instance, `i1` or `i2`. Every line but
`Crash` carries the ring after the step: `active`, `newest` and `requested`.

| Event | Model action | When the code logs it | `args` |
|---|---|---|---|
| `Refresh` | `Refresh`, or no change when the cache was current | an instance has read the key table | |
| `StoreRow` | `StoreRow` | the foreign key accepted the row, or refused it | `row`, `key`, `stored` |
| `RequestRotation` | `RequestRotation` | the flag is set | |
| `CommitPrepare` | `CommitPrepare` | commit | `key` |
| `CommitActivate` | `CommitActivate` | commit | `key` |
| `CommitReseal` | `CommitReseal` | commit, one line for each row of the batch | `row` |
| `CommitDelete` | `CommitDelete` | commit, or the foreign key refused the delete | `key`, `deleted` |
| `Crash` | `Crash` | the instance lost its operations and its cache | |

`ChooseKey`, `ScheduleRotation`, `PassWait` and `BeginStep` are silent. A trace cannot show when a writer
chose its key, but `StoreRow` names the key and the spec requires the same choice. `Silent` steps may
explain a due rotation at any time, so the trace check does not prove that the code waits. The unit tests
in `rust/crates/baukit-credential-vault/tests/managed_keys.rs` do that.

The code commits up to 100 rows in one transaction and the model one row per step. Nothing in the model
depends on the size of the batch, because the rows do not affect each other.

Golden traces in `traces/`:

| Trace | Shows |
|---|---|
| `sim_seed7.ndjson` | several rotations, and a paused writer whose row the foreign key refuses after the delete |
| `sim_seed150.ndjson` | a paused writer that stores its row first, so the foreign key refuses the delete |
| `sim_seed7_stores_a_row_with_a_deleted_key_rejected_at_50.ndjson` | seed 7, but the refused row is stored |
| `sim_seed150_deletes_a_key_in_use_rejected_at_45.ndjson` | seed 150, but the refused delete goes through |
| `misspelled_state_key_invalid_at_1.ndjson` | a line that does not match the schema |

## Paired test

`rust/crates/baukit-sim/tests/key_rotation.rs` runs the production loop, writers and readers of two
instances on `MemoryKeyRingStore`. Each actor is a future that the test polls by hand, so a writer
pauses between any two statements and a crash drops an instance at any of them. The `model-traces` step
checks the traces of `key_rotation_holds_on_every_seed`. The same test finds the lost row when the store has
no foreign key. `rust/crates/baukit-credential-vault/tests/adapter_vs_fake.rs` holds that store equal to
PostgreSQL, and `tests/managed_keys_postgres.rs` next to it runs the two races with the foreign key on
real transactions.
