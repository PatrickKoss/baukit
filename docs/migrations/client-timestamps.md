# The server checks every client timestamp

This concerns products that merge with `baukit_sync::hlc`. Until now nothing made a push handler check that a
client timestamp is not far in the future. A handler without the check stored the row, and the row won every
later last-writer-wins comparison. Now the types require the check.

| Before | After |
|---|---|
| request field `hlc: i64` | `hlc: ClientTimestamp`, with `#[schema(value_type = i64)]` for utoipa |
| `validate_client_timestamp(sent, now, drift)?` | `let hlc = sent.accept(now, drift)?`, which returns an `HlcTimestamp` |
| `decode(sent)` as a check of a request | `sent.accept(now, drift)`. `decode` checked only the range |
| `decode(stored)` | `HlcTimestamp::from_stored(stored)?.parts()` |
| `compare(left, right)` | `left.cmp(&right)` on two `HlcTimestamp` |
| `clock.now()?` and `clock.observe(remote)?` as `i64` | the same calls return an `HlcTimestamp`; `get()` gives the integer |

1. Change the timestamp in the domain model and in the port of the store to `HlcTimestamp`. This is the step
   that makes the compiler find each handler without the check. A product that keeps `i64` there and its own
   comparison gets no help from the types.
2. Change the field in every request type, also outside the sync route, such as a settings route that takes a
   timestamp. The JSON stays the same integer.
3. Answer `HlcError::RemoteTooFarAhead` and `HlcError::InvalidTimestamp` with a rejected outcome of that one
   row and `error.code()`. Do not answer the whole push with 422, because the client would send the batch
   again on every run. `InvalidPhysicalClock` and `InvalidMaxDrift` are faults of the server and stay a 500.
4. Handle `remote_too_far_ahead` in the client as
   [A refused timestamp](../../typescript/packages/sync-client/README.md#a-refused-timestamp) says.
5. Look for rows that are already in the future. This query lists them when the column is `hlc`:

   ```sql
   SELECT owner_id, id, hlc FROM product_records
   WHERE (hlc - 1) / 1000 > extract(epoch FROM now()) * 1000 + 86400000;
   ```

The wire format and the stored integers do not change. `HlcTimestamp` reads a `BIGINT` column with the
`sqlx-postgres` feature and fails on a value outside `1..=9007199254740991`. A table that stores 0 for "no
timestamp" needs `NULL` and `Option<HlcTimestamp>` instead.
