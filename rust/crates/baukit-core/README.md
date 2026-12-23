# baukit-core

`baukit-core` holds the handful of types that more than one Baukit crate needs to agree on:
deployment environment, log format, process kind, service identity, build info, resource-budget
measurements, a CSV export encoder, and the `Clock`, `Rng` and `SecretRng` ports. By default it depends on `serde`, `serde_json`, `thiserror`, `jiff` and `getrandom` and nothing else. The
optional `pagination` feature adds keyset pagination and pulls in `base64`, `ring`, and `uuid`. The
optional `media-grants` feature adds signed media grants and pulls in `base64`, `ring`, and
`zeroize`. The optional `webhook-signature` feature adds the `baukit-webhook-v1` signature and
pulls in `base64` and `ring`. The optional `sqlx-postgres` feature adds a savepoint for adapters
and [limits for database waits](#limits-for-database-waits), and pulls in `sqlx` and `tokio`.

## Why this crate exists at all

Configuration and telemetry both need to name the environment a process runs in. Left alone, each
would define its own `Environment` enum, and the moment a value crossed between them somebody would
write a conversion function that silently mapped an unknown string to a default.

Putting the type in one dependency-light crate solves that without the alternative cost. Telemetry
could have owned the vocabulary, but then every configuration-only consumer would inherit the
OpenTelemetry exporter stack to learn what `production` means. `baukit-config` and
`baukit-telemetry` re-export these types from their own APIs, so products import from the crate
they were already using and still get one type.

## Environment and log format

`DeploymentEnvironment` parses and displays as `local`, `testing`, `staging`, or `production`.
An unrecognized name is a `ParseEnvironmentError`, never a fallback to local.

`LogFormat::Auto` resolves against the environment: pretty output locally, newline-delimited JSON
everywhere else. Pick `Json` or `Pretty` explicitly to override.

```rust
use baukit_core::{DeploymentEnvironment, LogFormat};

assert_eq!(
    LogFormat::Auto.resolve(DeploymentEnvironment::Production),
    LogFormat::Json,
);
```

## Service identity

`ServiceIdentity` pairs a product name with a `ProcessKind` and produces the canonical service
name as `<product>-<process>`:

```rust
use baukit_core::{DeploymentEnvironment, ProcessKind, ServiceIdentity};

let identity = ServiceIdentity::new(
    "orders",
    ProcessKind::Api,
    "1.2.3",
    "abc123",
    DeploymentEnvironment::Production,
);

assert_eq!(identity.service_name(), "orders-api");
```

The API and worker processes of one product are separate services in logs, metrics, and traces, and
deriving the name from a shared type is what keeps them from disagreeing. `ProcessKind` covers
`Api`, `Worker`, `Migrate`, `Seed`, and `Agent`. Use `Agent` for a second binary that runs apart from
the product's services, such as an in-cluster collector, so it reports `<product>-agent` instead of
sharing the worker's `service.name`. `BuildInfo` carries version, commit, and the Rust version
used to compile the process; `baukit-runtime`'s `build_info!` macro fills it from the binary crate's
own Cargo metadata.

## Resource-budget measurements

The `limits` module measures trimmed Unicode scalar values, compact JSON UTF-8 bytes, byte slices,
and collection slices. A check returns the measured and allowed values. Products map
`LimitExceeded` into their own error code and keep the limit itself in product configuration.
`check_no_nul` and `check_json_no_nul` reject a NUL character, which PostgreSQL `text` and `jsonb`
cannot store.

```rust
use baukit_core::limits::{check_compact_json_utf8_bytes, check_trimmed_unicode_scalars};
use serde_json::json;

let text = check_trimmed_unicode_scalars("  e\u{301}  ", 2)?;
assert_eq!(text.measured(), 2);

let document = check_compact_json_utf8_bytes(&json!({"value": "é"}), 14)?;
assert_eq!(document.allowed(), 14);
# Ok::<(), Box<dyn std::error::Error>>(())
```

Trimming uses Rust's Unicode whitespace definition. It does not normalize text, so `é` is one
scalar and `e` followed by a combining acute accent is two. Compact JSON uses `serde_json` without
pretty printing.

`check_range(measured: u64, minimum: u64, maximum: u64)` checks inclusive bounds and returns
`Result<LimitRange, LimitRangeError>`. `LimitRange` and `LimitOutOfRange` expose `measured()`,
`minimum()`, and `maximum()`. `LimitRangeError::OutOfRange` carries a measurement outside the
range. `LimitRangeError::InvalidBounds` carries `InvalidLimitRange` when the minimum exceeds the
maximum, even if the measurement also falls outside those bounds.

```rust
use baukit_core::limits::check_range;
use std::time::Duration;

let interval = check_range(Duration::from_secs(3600).as_secs(), 3600, 2678400)?;
assert_eq!(interval.minimum(), 3600);
assert_eq!(interval.maximum(), 2678400);
# Ok::<(), baukit_core::limits::LimitRangeError>(())
```

Range checks use `u64` because duration seconds do not depend on pointer width. The existing
length and count checks keep `usize`. Range checks accept zero and equal bounds.

## CSV export

`export::encode_csv` writes RFC 4180 CSV for user-facing exports. Every record ends with CRLF, and a
cell is quoted when it contains a comma, a double quote, CR, or LF. A row holding one empty cell is
written as `""` so a reader still sees one field.

```rust
use baukit_core::export::{CsvCell, CsvOptions, encode_csv};

let rows = [
    vec![CsvCell::from("note"), CsvCell::from("amount")],
    vec![CsvCell::from("=HYPERLINK(\"https://example.test\")"), CsvCell::from(-5_i64)],
];
let csv = encode_csv(&rows, CsvOptions::new())?;
assert_eq!(csv, "note,amount\r\n\"'=HYPERLINK(\"\"https://example.test\"\")\",-5\r\n");
# Ok::<(), baukit_core::export::CsvEncodeError>(())
```

Formula neutralization is on by default. A text cell gets a leading apostrophe when its first
character is `=`, `+`, `-`, `@`, tab, or CR, or when `=`, `+`, `-`, or `@` follows leading spaces,
tabs, CR, or LF. Only these ASCII characters are checked. The apostrophe changes the value, so a
file that your own importer reads back must either strip it or be written with
`CsvOptions::without_formula_neutralization()`. Use the opt-out only for machine-read files that
never open in a spreadsheet.

Text that looks like a negative number, such as `"-5"`, is neutralized. Mark real numbers as
`CsvCell::Numeric`, or convert from `i64`, `u64`, or `f64`. A numeric cell must match the JSON
number grammar and is written unchanged; anything else, including `NaN` and infinities, fails with
`CsvEncodeError::InvalidNumericCell` carrying the row and column index but not the value.
`CsvOptions::with_byte_order_mark()` starts the output with U+FEFF for spreadsheet programs that
need it to detect UTF-8.

By default `CsvCell::Empty` and empty text both write an empty field. For a file your own importer
reads back, `CsvOptions::with_all_cells_quoted()` quotes every text and numeric cell and leaves empty
cells unquoted, and `CsvOptions::with_null_marker("\\N")` writes the marker for an empty cell and
quotes text with the same content. The marker is a `&'static str`; an empty marker or one holding a
double quote, comma, CR, or LF panics, and fails the build when the options are a `const` item.

The shared vectors live in `fixtures/export-csv/csv-encoding-v1.json`; `@baukit/data-contracts`
passes the same file.

## Keyset pagination

Enable the `pagination` feature to use `baukit_core::pagination` from domain and service crates
without depending on Axum:

```toml
baukit-core = { version = "0.51", features = ["pagination"] }
```

`PageParams` validates `limit` and carries the still-encoded cursor. `Page::from_rows` truncates an
over-fetched row set and issues the next `Cursor`. The cursor is base64url JSON holding a version,
the keyset position, and a short hash of the normalized request filters, so a cursor replayed
against other filters fails with `PaginationError::InvalidCursor`. `Page` serializes as
`{ "items": [...], "nextCursor": "..." }`, with `nextCursor` set to `null` on the last page.

`PageKey<T, K = Uuid>` holds the sort value and the tie-breaker. Most lists break ties on the row
UUID and read the position back with `cursor.page_key::<T>()`. A list ordered by a composite or
non-UUID key picks another `K`, for example `PageKey::new(source, target)` for rows ordered by two
text columns, and reads it back with `cursor.page_key_as::<String, String>()`. The tie-breaker is
stored through `Display` and parsed back through `FromStr`. A list ordered only by its ID passes
the ID as both parts. Bind the tenant or other scope by putting it in the normalized filters.

`Cursor::decode` rejects input longer than `MAX_CURSOR_BYTES` (4096 bytes) before it base64-decodes
or parses anything, so an oversized query parameter costs no allocation. `Cursor::encode` returns
the same error rather than issue a cursor that `decode` would reject. `baukit-http` converts
`PaginationError` into a field-level `validation_failed` error; its README has a handler example.

## Signed media grants

Enable the `media-grants` feature to sign short-lived URLs for media that an edge proxy serves
from object storage:

```toml
baukit-core = { version = "0.51", features = ["media-grants"] }
```

A grant is the query `expires=<unix seconds>&keyId=<id>&mode=playback&signature=<base64url>`. The
signature is unpadded base64url of HMAC-SHA256 over `"{path}\n{expires}\nplayback\n{keyId}"`, keyed
with the base64url-decoded secret. `media_grant::signing_input` returns those exact bytes.

```rust
use baukit_core::media_grant::{MediaGrantKey, MediaGrantKeyRing, MediaGrantRequest};

let current = MediaGrantKey::from_base64url(
    "current_2026_09",
    "MDEyMzQ1Njc4OWFiY2RlZjAxMjM0NTY3ODlhYmNkZWY",
)?;
let ring = MediaGrantKeyRing::new(current, None)?;
let now = 2_000_000_000;
let grant = ring.sign("/media/clip.mp4", now + 300, now)?;
assert_eq!(
    grant.query(),
    "expires=2000000300&keyId=current_2026_09&mode=playback\
     &signature=mBO757nN11v6RkL2jFteEiNklevsoA7G1Rl-yHoL9gg",
);

let query = grant.query();
let verified = ring.verify(MediaGrantRequest {
    method: "GET",
    path: "/media/clip.mp4",
    query: &query,
    now,
})?;
assert_eq!(verified.key_id(), "current_2026_09");
# Ok::<(), Box<dyn std::error::Error>>(())
```

`MediaGrantKey::from_base64url` takes a canonical unpadded base64url secret that decodes to at
least 32 bytes and a key ID matching `[A-Za-z0-9][A-Za-z0-9_-]*` of at most 64 bytes. Generate a
secret with `openssl rand 32 | basenc --base64url | tr -d '='`. `MediaGrantKeyRing` signs with the
current key and verifies grants from either.

Build one `MediaGrantKeyRing` at startup and share it; there is no reload API. To rotate, restart
with the new key as current and the old key as previous. Roll the edge verifier first, so it knows
the new key before the first grant signed with it arrives. Once the longest grant lifetime has
passed, restart again without the previous key.

The signer issues grants at most `MAX_GRANT_LIFETIME_SECONDS` (3600) ahead. The verifier accepts an
expiry up to 60 seconds further, so a verifier clock that lags the signer's still accepts a fresh
grant. There is no grace after expiry: `expires <= now` fails with `expired`.

Paths must already be normalized: a leading `/`, at most 512 bytes, and segments of
`[A-Za-z0-9._-]` that do not start with `.`. Percent-encoding, empty segments, dot segments, and
backslashes fail with `invalid_path`, so a verifier never decodes or normalizes before it checks
the signature. Keep the product's allowlist of media paths in the proxy's routing. The query must
hold exactly the four parameters in the order above.

The verifier compares signatures with `aws_lc_rs::hmac::verify` in constant time. `Debug` output for
keys, grants, and requests redacts secrets, signatures, and queries, and error messages name only
the failed check. `MediaGrantError::code` and `MediaGrantKeyError::code` return the snake_case
codes the edge verifier uses. `deploy/media-grants` has the njs verifier for nginx. Both pass
`fixtures/media-grants/vectors-v1.json`, whose expected signatures come from an independent
generator.

## Webhook signature

Enable the `webhook-signature` feature to sign outbound webhooks and verify them on the receiving
side:

```toml
baukit-core = { version = "0.51", features = ["webhook-signature"] }
```

`webhook_signature::sign_webhook_hmac_sha256` signs the delivery with HMAC-SHA256 over the version
line `baukit-webhook-v1`, the Unix timestamp, the byte length of the delivery ID, the delivery ID,
and the raw body, each field before the body ending in `\n`. It returns `v1=` followed by the
unpadded base64url tag. `webhook_signing_input` returns the exact signed bytes.

```rust
use baukit_core::webhook_signature::{sign_webhook_hmac_sha256, verify_webhook_hmac_sha256};

let body = br#"{"event":"created"}"#;
let signature = sign_webhook_hmac_sha256(b"current-secret", 1_800_000_000, "delivery-7", body);
assert_eq!(signature, "v1=UpNJdPkf1wS7p7DY75L8nz7Rz_BUPFFlEOX3ma4py7w");
assert!(verify_webhook_hmac_sha256(
    [b"previous-secret".as_slice(), b"current-secret".as_slice()],
    1_800_000_000,
    "delivery-7",
    body,
    &signature,
));
```

Header names stay product configuration: send the signature, the timestamp, and the delivery ID in
separate headers. Every retry of one delivery reuses the timestamp, delivery ID, and body, so its
signature does not change. `verify_webhook_hmac_sha256` takes the current key and any key still in
its rotation overlap, compares in constant time, and returns `false` for a missing prefix, padding,
hex, or a truncated tag. The timestamp window and delivery ID dedupe are receiver policy and are
not checked here. `fixtures/webhooks/signature-v1.json` pins the signing bytes, signatures, and
verification results for other runtimes.

## Savepoint

Enable the `sqlx-postgres` feature to use `baukit_core::savepoint::Savepoint` in an adapter that
writes in the transaction of its caller. `Transaction::begin` of sqlx 0.9.1 ends that transaction
when its `SAVEPOINT` fails or its future is dropped, and later writes of the caller commit one by
one. `Savepoint` sends the statements itself:

```rust,no_run
use baukit_core::savepoint::Savepoint;
use sqlx::PgConnection;

async fn store_note(connection: &mut PgConnection, note: &str) -> Result<(), sqlx::Error> {
    let mut savepoint = Savepoint::open(connection).await?;
    let stored = sqlx::query("INSERT INTO notes (body) VALUES ($1)")
        .bind(note)
        .execute(savepoint.connection())
        .await
        .map(|_| ());
    savepoint.close(stored, |error| error).await
}
```

`close` keeps the writes on `Ok` and undoes them on `Err`. The connection needs an open transaction.
A savepoint that is dropped undoes nothing.

### Lend a transaction to other code

A product port that gets your transaction can hide a database error, drop a nested `begin`, or send
`ROLLBACK` itself. PostgreSQL then rolls back, and sqlx 0.9.1 still reports a successful commit. Mark
the transaction before the call and check the mark after it:

```rust,no_run
use baukit_core::savepoint::{BEGIN_LENT, take_back_transaction};
use sqlx::{PgConnection, PgPool};

async fn product_hook(connection: &mut PgConnection) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM notes").execute(connection).await.map(drop)
}

async fn run(pool: &PgPool) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin_with(BEGIN_LENT).await?;
    product_hook(&mut tx).await?;
    take_back_transaction(&mut tx).await?;
    tx.commit().await
}
```

- `BEGIN_LENT` begins and marks in one round trip. `lend_transaction(&mut tx)` marks a transaction
  that is open already.
- `take_back_transaction` checks and removes the mark. `require_lent_transaction` checks it and marks
  again for the next hook. Each is one round trip.
- `require_open_transaction` checks a transaction that nobody marked before the hook ran. It does not
  notice a `COMMIT` or `ROLLBACK` that the hook sent as SQL text.

The mark is a savepoint named `baukit_lent`, which the transaction takes with it when it ends. The
check returns `sqlx::Error::Protocol` with `TRANSACTION_ENDED`, or the database error of an aborted
transaction. It does not know the name of the hook, so log that where you call it.

After an error the transaction is over. Drop it and write nothing more on it. The check also rolls
back a transaction that the hook began as SQL text and that sqlx does not count, so the pool gets a
clean connection. It cannot do that when you skip it because the hook returned an error. When a hook
sent `COMMIT`, everything written before it is stored, and the check only keeps you from reporting
success. What a hook writes after it ended the transaction can be stored too. A hook that lends the transaction on and returns without taking it back hides a later
end from you, because its own mark has the same name. Open the transaction through sqlx: a hook that
calls sqlx's `begin` on one that was opened as SQL text ends it, and the check then fails.

## Limits for database waits

sqlx 0.9.1 waits for an answer without a limit and sets no TCP keepalive. When the network drops a
connection after PostgreSQL got the statement, no error arrives, not even the one of
`statement_timeout`. A background loop then stands still until the process restarts. A request has the
timeout of its route, a loop needs a limit of its own. `baukit_core::answer_limit` (feature
`sqlx-postgres`) has it:

```rust,no_run
use baukit_core::answer_limit::{ANSWER_LIMIT, answered_on};
use sqlx::PgPool;

async fn delete_drafts(pool: &PgPool) -> Result<u64, sqlx::Error> {
    let expired = sqlx::query("DELETE FROM drafts WHERE expires_at < now()");
    let deleted = answered_on(pool, ANSWER_LIMIT, async |connection| {
        expired.execute(connection).await
    })
    .await?;
    Ok(deleted.rows_affected())
}
```

- `answered_on` runs one statement or one short transaction. It opens the transaction itself, so `work` must not
  send `BEGIN` or `COMMIT`. A pass of many independent statements calls it once for each.
- `in_transaction` runs one transaction of many statements. Put `answered` around each statement in it, and no limit
  around the whole.
- PostgreSQL ends a statement itself 5 seconds before the limit, or a fifth of it for limits under 25 seconds. The
  caller gets the error of the server and nothing is written. A shorter `statement_timeout` of the pool stays, a longer
  one does not count here.
- When the answer is missing, the call returns `sqlx::Error::Io` with `TimedOut`. PostgreSQL may have done the work,
  because the answer to the `COMMIT` can be the one that is lost, and `statement_timeout` does not end a slow `COMMIT`.
  The next run has to be safe to repeat, for example because it deletes by age or updates only rows that still match.
- A call that ends early, by an error or because its caller dropped it, keeps its place in the pool until the server has
  answered. So the server never works on more statements of the pool than the pool has places. When no answer comes, the
  place is free after the limit once more and 5 seconds, for `ANSWER_LIMIT` 40 seconds after the call ended.
- After `Ok` sqlx pings the connection before the pool takes it back, without a limit. When the network goes during that
  ping, the place stays taken until TCP gives up, on Linux after about 15 minutes. The caller has its answer by then.
- `ANSWER_LIMIT` is 35 seconds, 6 more than the default `statement_timeout`. Take a longer limit for a statement that
  reads many rows.

The background work of the baukit crates has these limits:

| Work | Limit | After it |
|---|---|---|
| Claim with its sweeps, renewal, completion, failure, release, cancellation check and queue sampling of `PostgresJobStore` | 35 s per operation | The runner logs a store error and tries again with backoff. A lost claim comes back when its lease expires. |
| Enqueue, requeue and cancellation request of `PostgresJobStore` | 35 s | The caller gets `StoreError::Database`, and the job can exist all the same. Set an idempotency key and repeat the call. |
| `PostgresJobStore::cleanup_terminal_jobs` and its purge | 5 minutes per batch | The purge of that table fails and the next maintenance run repeats it |
| `spawn_enqueue_listener` | 35 s to connect, then a check after each quiet minute with 35 s to answer | Wakes the runner once and reconnects. Polling finds the jobs enqueued until then. |
| Handlers in a worker, such as suite delivery, erasure, data-subject exports and the daily maintenance | The timeout of the job, 10 minutes in the generated worker | The attempt fails and the job is retried |
| `Maintenance::run` | 15 minutes per batch, 35 s for the check that the table exists | The purge of that table fails and the next table follows |
| Purges of `baukit-auth` | 5 minutes | As above |
| Hourly cleanup of the suite links | 5 minutes per statement | The pass rolls back. The next pass runs an hour later |
| `KeyRotation::start` and `KeyRotation::pass` | 35 s per step, 2 minutes per call of `SealedRows` or `KeyChangeLog`, a batch of 100 rows for `reseal` | `start` returns the error, a pass runs again at the next interval |
| `ManagedKeys::refresh` | 5 s | The cached keys stay |
| Erasure reports of the generated platform backend | 35 s per statement | The next run reports what is left |

`baukit_ops::connect_for_migrations` turns `statement_timeout` off on purpose. The deadline of the migration Job ends it.

`KeyRotation` and the purges of `baukit-auth` run on a connection that the limit only drops. The pool of `baukit-ops` frees its place after
`statement_timeout` plus 5 seconds more.

## Time and randomness ports

Code that reads the time or draws random numbers takes a port, so a test can drive it.

- `Clock` returns wall time (`now`, a `jiff::Timestamp`) and monotonic time (`instant`).
  `SystemClock` is the production adapter. `baukit_test::SimClock` follows tokio's paused clock, so
  `tokio::time::advance` moves both readings.
- `Rng` feeds jitter, backoff and scheduling. `SplitMixRng::from_entropy()` is the production
  adapter, and `SplitMixRng::with_seed` gives a repeatable sequence anywhere.
- `SecretRng` feeds tokens, OAuth states and link secrets. `OsSecretRng`, the operating system
  CSPRNG, is the only adapter in production crates. `SplitMixRng` does not implement it. The seeded
  `baukit_test::SeededSecretRng` exists only behind the `test-support` feature of `baukit-test`.

```rust
use baukit_core::clock::{Clock, SystemClock};
use baukit_core::rng::{OsSecretRng, SecretRng};

let mut secret = [0_u8; 32];
OsSecretRng.fill_secret(&mut secret).expect("the OS CSPRNG is available");
assert!(SystemClock.now() > baukit_core::clock::Timestamp::UNIX_EPOCH);
```

Services that read the time take a `C: Clock` type parameter that defaults to `SystemClock` and
a `with_clock` builder. Queries that decide a lease, an expiry, a purge or a schedule bind the
clock's time as a parameter instead of calling SQL `now()`. Audit columns such as `created_at` and
`updated_at` keep `now()`.

## Scope

No exporters, no async runtime, no HTTP framework, no operational routing, and no product limit
policy. A type or function earns a place here only when two crates would otherwise define it twice.
Everything else belongs in the crate that owns the behavior.
