# M-09 KeyRotation

One ring of data keys in PostgreSQL. Each key row is `prepared`, `active`, `retiring` or deleted. Instances
cache the keys, any of them may run the rotation loop under the ring's row lock, writers pause between
choosing a key and storing a row, and any instance can crash at any point.

The model came before the code. This page lists the transactions the code must use for the model to apply.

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

| Model | Implementation |
|---|---|
| `keyState`, `waited` | a row of the key table: its state, and the age of that state by the database clock |
| `requested` | a flag on the ring's row |
| `rowKey` | the key version column of a row that holds a sealed secret |
| `cache`, `Refresh` | an instance's copy of the key table, replaced as a whole every 60 seconds |
| `MissReadsDatabase` | an instance that meets an unknown version reads that key from the database |
| `ChooseKey`, `StoreRow` | sealing with the cached active key, then the `INSERT` or `UPDATE`, any time later |
| `Crash` | process death and restart: its transaction rolls back and it starts with a fresh cache |
| `ScheduleRotation` | the active key is older than 90 days and no key is prepared |
| `RequestRotation` | `POST /admin/keys/rotate` |
| `PassWait` | 5 minutes as `prepared`, or 24 hours as `retiring` |
| `BeginStep` | the loop locks the ring's row and reads what to do |
| `CommitPrepare`, `CommitActivate`, `CommitReseal`, `CommitDelete` | the commit of that one step |

A request during a running rotation is kept. If a key is already prepared, that key becomes active first,
then the loop prepares another one. The requester always gets a key that did not exist at the request.
Requests before the next `CommitPrepare` count as one.

## Transactions the code must use

Every transaction runs at `READ COMMITTED`. Table and column names are examples.

Schema:

- `data_keys` has the primary key `(ring, version)`. A partial unique index on `(ring) WHERE state = 'active'`
  backs `OneActiveKey`.
- Every table with a sealed secret has `FOREIGN KEY (ring, key_version) REFERENCES data_keys ON DELETE
  RESTRICT`, with both columns `NOT NULL` when a secret is present. It is not deferrable.
- Sealed data that a ring protects lives only in such rows. The foreign key cannot protect a cookie, a queue
  message or a file sealed with a data key.

Instances:

1. **Refresh.** One `SELECT version, state, wrapped_key FROM data_keys WHERE ring = $1`. Replace the whole
   cache with the result. Two statements could see two states of the ring.
2. **Store.** Seal with the cached active key, then `INSERT` or `UPDATE` the ciphertext and `key_version` in one
   statement. On a foreign key violation, refresh, seal again with the new active key and retry. The caller's
   write must not get lost.
3. **Open.** Read the row. If its version is not cached, select that key from `data_keys` on the same server
   that returned the row. If the key is gone too, the row was sealed again in between, so read the row
   again. Only a row whose second read still names a missing key is an error. A join that returns the row
   and its wrapped key in one statement needs no second read.
4. **Request.** `UPDATE key_rings SET rotation_requested = true WHERE ring = $1`. Do not replace the flag by
   comparing timestamps. `now()` is the start of a transaction, so a request that waited for the ring's lock
   can commit after a key that looks newer.

The rotation loop runs each step in its own transaction:

1. `SELECT ... FROM key_rings WHERE ring = $1 FOR UPDATE`, as the first statement. Every statement after it
   then sees all earlier steps.
2. Read `data_keys` and choose one step from what is there now. Keep nothing from an earlier transaction, so a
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

Do not take `FOR UPDATE` on a `data_keys` row. The foreign key check of an insert holds `FOR KEY SHARE` on it,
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

No code had this protocol when the model was written. Here a `_current` config describes a design that must not
be built, not today's code.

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

- Wrapping by the root key and its rotation.
- Rows that fail to open during the reseal. Such a row keeps its key alive, so the rotation never ends. An alert
  has to report it.
- A ring that cannot reseal, such as the erasure hash keys. The safety properties hold for it, because they assume
  nothing about the reseal. `RetiringKeyIsDeleted` then depends on the rows going away.
- Two rows for one subject under two hash versions.

## Paired test

None yet. The model has no trace spec, because `baukit check model-traces` requires code that emits the
events. The change that adds the rotation loop also adds `KeyRotationTrace.tla` and its traces.
