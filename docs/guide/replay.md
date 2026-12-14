# Record and replay requests

A captured request becomes a cassette: one NDJSON file with the redacted request, every outbound
call it made through `baukit-egress`, and every job it enqueued. A test replays the cassette against
the app without the network, with the clock readings of the recorded request, and checks that the
response matches. Use it to turn a bug seen on testing or staging into a failing test.

## Turn capture on

Capture is off by default. It needs a `[replay]` section in the config, and even then it records
only requests that send `x-baukit-capture: 1`. `CaptureLayer::from_config` refuses to start when
capture is on in production.

```toml
[replay]
capture = true
directory = "cassettes"
key = "at least 32 bytes, from a secret store"
secret_headers = ["x-api-key"]
redact_fields = ["email", "display_name"]
max_body_bytes = 1048576
```

Add the layer outside `establish_principal`, so the subject the request authenticates as is known
to the cassette:

```rust,ignore
use baukit_http::capture::CaptureLayer;

let capture = CaptureLayer::from_config(&config.replay, config.environment)?;
let mut router = routes.layer(middleware::from_fn_with_state(auth, establish_principal));
if let Some(capture) = capture.clone() {
    router = router.layer(capture);
}
```

A request body over `max_body_bytes` gets 413 and no cassette.

Build the app with `CapturedClock` in place of `SystemClock`. It returns the same time, and while a
captured request runs it also puts each reading into the cassette:

```rust,ignore
use baukit_core::{capture::CapturedClock, clock::SystemClock};

let items = ItemService::new(repository, CapturedClock(SystemClock), OsSecretRng);
```

Without it the replay knows only when the request arrived, and a response with a server timestamp
never matches.

## What a cassette holds

The first line is a header with the format, the baukit version, the id of the redaction key, the
request id, the keyed hash of the subject, the time the request arrived and the readings of the
`CapturedClock`. Each further line is
the inbound exchange, an egress call or a job, in that order.

- `authorization`, `cookie`, `set-cookie` and `proxy-authorization` values become `[redacted]`, and
  so does every header in `secret_headers`.
- A JSON field named in `redact_fields`, at any depth, becomes `hmac-sha256:<hex>` under the
  configured key. Equal values give equal hashes, so a replay can still compare them.
- A body that is not JSON keeps only its length and keyed hash.
- Query values become keyed hashes, and URL user info and fragments are dropped.

`baukit check` rule `replay-redaction` fails when `data-inventory.toml` marks a column personal or
`credential` and `redact_fields` does not list it.

## Where cassettes live

The store writes `<request id>.ndjson` into `directory`, which it creates with mode 0700. Files are
0600. A symlinked directory is refused. The request id comes from `x-request-id` when it holds only
ASCII letters, digits, `-` and `_` and is at most 64 bytes, otherwise from a new UUID. The store
never replaces a cassette: a second request with the same id gets no cassette and a warning in the
log.

The layer deletes cassettes older than 7 days when it starts. After that it checks once a day, when
it writes a new cassette. With capture turned off nothing purges the directory, so delete it when
you turn capture off. To delete a subject's cassettes when its account is erased, wrap the product
erasure:

```rust,ignore
use baukit_erasure::CassetteErasure;

let product = CassetteErasure::new(ProductRows, capture);
service.erase(subject, organization, idempotency_key, &product).await?;
```

The process that runs the erasure needs the same `directory` and the same `key` as the process that
captures. If the API writes cassettes and a worker erases accounts, mount one volume in both and
give both the same `[replay]` section. A worker that sees another directory or holds another key
deletes nothing, and the erasure still reports success. Only the 7-day purge in the API then removes
the cassettes. Changing the key has the same effect on cassettes written under the old one.

`CaptureLayer::erase_subject(subject)` does the same outside an erasure run, with the same limits.

`baukit new` wires neither the capture layer nor `CassetteErasure`. When you add them, describe the
processing in `data-inventory.toml`, and mention erasure only if the product erasure is wrapped:

```toml
[purposes.replay]
description = "Record redacted requests outside production to reproduce bugs. Cassettes expire after 7 days."
store = "app-functionality"
```

## Replay a cassette in a test

`baukit_test::replay::load` reads a cassette and refuses one with an unknown format or a different
key id. `baukit_test::replay::run` builds the app with a `ReplaySetup`, sends the recorded request,
and returns a `ReplayOutcome`.

```rust,ignore
use baukit_test::replay;

let cassette = replay::load(&path, &redactor)?;
let outcome = replay::run(&cassette, &redactor, |setup| {
    let client = guarded_client.with_transport(setup.transport);
    build_app(client, setup.clock)
})
.await?;
assert!(outcome.matches(), "{outcome:?}");
```

`setup.transport` answers the app's egress calls from the cassette in recorded order. A call that
does not match the next recording fails with `EgressError::Unrecorded` and never reaches the
network.

`setup.clock` is a `ReplayClock`. Put it where the captured app had `CapturedClock`. The code that
handles the request gets the recorded readings in order. Startup code, spawned tasks and readings
after the last recorded one get a time that runs on from the recorded one.

A response still differs on replay in these cases:

- It holds a time from the database (`now()`), from `Timestamp::now()` or from another clock than the
  `CapturedClock`.
- It holds a random value, such as a new UUID.
- A spawned task read the clock for it. The recording follows only the task of the request.
- The code under test reads the clock more or less often than when the cassette was recorded. The
  readings after the difference shift by one.

The recorded request goes out without its `[redacted]` headers, so the app under replay needs a
test verifier that accepts the request without a bearer token. Listed JSON fields go out as their
hashes. A request whose body was not JSON cannot be sent again, and `run` returns
`RunError::OpaqueRequestBody`.

`outcome.matches()` is true when the status is equal, the keyed hash of the redacted response body
is equal, and the replay used every egress recording.

See [Outbound HTTP and limits](outbound-and-limits.md#record-and-replay-outbound-calls) for the
egress side and [Jobs](jobs.md#captured-requests) for jobs.
