# Changelog

All notable changes to `baukit-push` are documented here.

## [Unreleased]

## [0.56.0] - 2027-01-02

## [0.55.0] - 2026-12-31

## [0.54.0] - 2026-12-31

## [0.53.0] - 2026-12-29

## [0.52.0] - 2026-12-25

## [0.51.4] - 2026-12-23

### Fixed

- A send that ends after its owner's erasure no longer stores a delivery claim or a receipt ticket. An erased owner no longer drops the tickets of other owners in the same batch, and `record` skips tickets of unregistered tokens.
- `claim` still answers for owners without a registered device, such as browser-only users. The foreign key from `push_delivery_claims.owner_id` to your owner table refuses a claim after the erasure. A product without that key turns on `with_device_check`, and then `claim` returns `None` for an owner without a device.
- `erase_owner_push_devices`, `erase_owner_delivery_claims` and `erase_owner_pending_receipts` take the owner's lock before the delete reads its snapshot, so a registration, claim or ticket that commits during the wait is erased too. Inside one `READ COMMITTED` transaction they can run in any order.

### Changed

- The three erase functions take `&PgPool` or `&mut PgConnection`. Calls with `&pool` and `&mut *tx` compile as before. Pass `&mut *connection` for a pooled connection. Code that is generic over `PgExecutor` has to name one of the two types. Call them before you delete the owner row, because the other order can deadlock with a running claim or registration. Open the transaction with `pool.begin()`: sqlx does not see a plain `BEGIN` statement, and the functions then commit it.

### Added

- `PostgresDeliveryClaimStore::with_device_check`, `MemoryDeliveryClaimStore::with_device_check`, `MemoryDeliveryClaimStore::erase_owner` and `MemoryPendingReceiptStore::with_registry`.

## [0.51.3] - 2026-12-20

## [0.51.2] - 2026-12-20

## [0.51.1] - 2026-12-19

## [0.51.0] - 2026-12-18

## [0.50.0] - 2026-12-17

## [0.49.3] - 2026-12-17

## [0.49.2] - 2026-12-16

## [0.49.1] - 2026-12-16

## [0.49.0] - 2026-12-15

## [0.48.0] - 2026-12-14

## [0.47.1] - 2026-12-14

## [0.47.0] - 2026-12-14

- `push_sign_off_router` serves `POST /push/sign-off`. A device without a session sends its token and install secret there and removes its own registration. Every well-formed request gets the same `204`. The route has its own rate limit for each client IP and refuses requests while the limiter's store is down.
- `DeviceRegistry` has a new required method, `unregister_installation`. A custom registry must add it. The registries in this crate have it.
- The install secret digest is compared in constant time, also when a token moves to another owner.
- Fix: `take_due` and the purges of delivery claims and pending receipts keep their limit. PostgreSQL could run the limited `SELECT` inside `IN (...)` once per row, and one batch then took every matching row.

## [0.46.0] - 2026-12-14

- `models/SendOnce` checks delivery claims. `tests/send_once_trace.rs` writes its traces behind the `trace-validation` feature, which no production build needs.
- `purges` lists the purges of `push_delivery_claims` and `push_pending_receipts` for the maintenance run.

## [0.45.0] - 2026-12-13

## [0.44.0] - 2026-12-12

## [0.43.2] - 2026-12-12

## [0.43.1] - 2026-12-12

## [0.43.0] - 2026-12-11

- `tests/adapter_vs_fake.rs` holds the memory device registry, delivery claim store and pending receipt store equal to PostgreSQL on generated command streams.

## [0.42.0] - 2026-12-11

## [0.41.1] - 2026-12-08

## [0.41.0] - 2026-12-07

## [0.40.0] - 2026-12-06

## [0.39.0] - 2026-12-05

## [0.38.0] - 2026-12-04

## [0.37.0] - 2026-12-03

## [0.36.1] - 2026-12-02

## [0.36.0] - 2026-12-01

## [0.35.1] - 2026-12-01

## [0.35.0] - 2026-12-01

## [0.34.1] - 2026-11-29

## [0.34.0] - 2026-11-29

- Breaking: `PushSender`, `PushReceiptSource`, `DeviceRegistry`, `DeliveryClaimStore` and `PendingReceiptStore` are `Send + Sync + 'static` and return `impl Future + Send`. `PushFuture`, `PushReceiptFuture` and `PushStoreFuture` are removed, and none of the traits is dyn compatible. See `docs/migrations/generic-ports.md`.
- New `push_receipts_total{outcome}` counter (`delivered`, `token_dead`, `rejected`), one sample per ticket `poll_pending_receipts` settled, registered at zero with the send counters. New alert `BaukitPushReceiptsFailing` fires when more than 10% of settled receipts are rejections, which the send-side `BaukitPushDeliveryFailing` counts as `accepted`.

## [0.33.0] - 2026-11-28

- `PushConfig` derives `Serialize` for the `baukit-config` default layer. `request_timeout_ms` serializes in milliseconds and `access_token` is `#[serde(skip_serializing)]`.

- Breaking: `PushError::Refused { retry_after }` is a new variant for a send the egress client refused before it reached the provider, because its circuit is open or its in-flight limit is full. It used to arrive as `PushError::Transport` with `RetryClass::RetryAfter`, the same as a provider `429`. Exhaustive matches on `PushError` need a new arm. It counts as `outcome="failed"` in `push_notifications_total`.
- `ExpoPushSender::send` counts each notification in `push_notifications_total` by `outcome`: `delivered`, `accepted`, `token_dead`, `rejected`, or `failed` for notifications a failed request left unsent. The name is exported as `PUSH_NOTIFICATIONS_TOTAL`, and every outcome is registered at zero when the sender is built.

## [0.32.0] - 2026-11-27

- Breaking: `PushSender::send` fails with `PushSendError` instead of `PushError`. A failing chunk no longer drops the tickets of the chunks Expo already accepted: the error carries their `outcomes` and the `unsent` messages, so a retry resends only those. It replaces `PushError::Partial` and `PushError::completed_outcomes` from 0.31.0.

## [0.31.0] - 2026-11-26

### Changed

- Breaking: `DeviceRegistration` has a new public field `install_secret`. Build registrations with `DeviceRegistration::new` and `with_install_secret`.
- Breaking: `PushError::Partial` carries the outcomes of chunks that were sent before a later chunk failed. Read them with `PushError::completed_outcomes`.
- A token held by another owner moves only with its install secret. Otherwise registration fails with `PushStoreError::TokenHeldByAnotherOwner`. Rows without a secret still move and log a warning.

### Added

- Breaking: `DeliveryClaimStore::claim` returns `Option<ClaimToken>` and `release` takes that token, so a stale claimer cannot release a newer claim. Migration `0006_baukit_push_delivery_claim_ids.sql` (`POSTGRES_PUSH_DELIVERY_CLAIM_IDS_MIGRATION_SQL`) adds the column.
- Migration `0005_baukit_push_install_secrets.sql` (`POSTGRES_PUSH_INSTALL_SECRETS_MIGRATION_SQL`). Migration `0007_baukit_push_validate_install_secret_hash.sql` (`POSTGRES_PUSH_VALIDATE_INSTALL_SECRET_HASH_MIGRATION_SQL`) validates its length check. See `docs/migrations/push-install-secrets.md`.

## [0.30.6] - 2026-11-26

## [0.30.5] - 2026-11-26

## [0.30.4] - 2026-11-25

## [0.30.3] - 2026-11-24

## [0.30.2] - 2026-11-24

## [0.30.1] - 2026-11-24

## [0.30.0] - 2026-11-23

## [0.29.0] - 2026-11-23

- Require sqlx 0.9.1. sqlx-postgres 0.9.0 counted a transaction only after `BEGIN` returned, so a `begin()` future dropped mid-await left the server connection inside a transaction. The pool then handed that connection to the next borrower, whose statements ran inside it. 0.9.1 counts the transaction before sending `BEGIN`, and products resolve it through this crate's minimum.

## [0.28.8] - 2026-11-22

## [0.28.7] - 2026-11-22

## [0.28.6] - 2026-11-22

## [0.28.5] - 2026-11-22

## [0.28.4] - 2026-11-19

## [0.28.3] - 2026-11-19

## [0.28.2] - 2026-11-18

## [0.28.1] - 2026-11-18

## [0.28.0] - 2026-11-17

- BREAKING: chrono is replaced by jiff 1.0. `DeliveryClaim::local_date` and `DeliveryClaim::new` use `jiff::civil::Date`. `RECEIPT_POLL_DELAY` and `RECEIPT_RETENTION` are `jiff::SignedDuration`. `PendingReceipt::sent_at`, `DeviceRegistration` timestamps and every store `now` or cutoff argument use `jiff::Timestamp`. See the type mapping in `cli/CHANGELOG.md`.

## [0.27.4] - 2026-11-17

## [0.27.3] - 2026-11-17

## [0.27.2] - 2026-11-17

## [0.27.1] - 2026-11-17

## [0.27.0] - 2026-11-17

## [0.26.7] - 2026-11-17

## [0.26.6] - 2026-11-17

## [0.26.5] - 2026-11-17

## [0.26.4] - 2026-11-16

## [0.26.3] - 2026-11-16

## [0.26.2] - 2026-11-16

## [0.26.1] - 2026-11-16

## [0.26.0] - 2026-11-16

## [0.25.2] - 2026-11-13

## [0.25.1] - 2026-11-13

## [0.25.0] - 2026-11-13

## [0.24.0] - 2026-11-12

## [0.23.0] - 2026-11-12

## [0.22.0] - 2026-11-11

## [0.21.0] - 2026-11-10

## [0.20.0] - 2026-11-10

## [0.19.2] - 2026-11-08

## [0.19.1] - 2026-11-08

## [0.19.0] - 2026-11-07

### Changed

- `ExpoPushSender` sends every request through a `baukit-egress` `GuardedClient`. The default client reaches only the configured endpoint's scheme, host and port; the raw `reqwest` transport is gone. `with_guarded_client` still replaces it. Non-success statuses and parse failures now report through the egress error classes.
- The crate no longer depends on `reqwest`.

## [0.18.3] - 2026-11-07

## [0.18.2] - 2026-11-06

## [0.18.1] - 2026-11-05

## [0.18.0] - 2026-11-05

## [0.17.1] - 2026-11-03

## [0.17.0] - 2026-11-02

## [0.16.0] - 2026-11-02

## [0.15.0] - 2026-11-02

## [0.14.1] - 2026-11-01

## [0.14.0] - 2026-11-01

## [0.13.0] - 2026-10-31

## [0.12.2] - 2026-10-31

## [0.12.1] - 2026-10-31

## [0.12.0] - 2026-10-30

## [0.11.3] - 2026-10-28

## [0.11.2] - 2026-10-28

## [0.11.1] - 2026-10-24

## [0.11.0] - 2026-10-22

### Added

- Add `ExpoPushSender::with_guarded_client(GuardedClient)` for ticket requests
  and immediate or deferred receipt requests through `baukit-egress`. The
  dependency is direct and needs no feature flag. Guarded failures retain the
  guard's retry classification and omit provider response bodies.

### Changed

- Keep accepted tickets as `PushDeliveryStatus::Accepted` when an immediate
  receipt fetch fails, on both transports. Callers can persist the ticket and
  poll later instead of sending the notification again. Deferred receipt calls
  still report failures.
- Use a manual `ExpoPushSender` debug formatter that omits endpoint URLs and
  credentials.
- Log failed immediate receipt fetches at debug level with retryability and no
  notification data. Mark guarded authorization headers sensitive.

## [0.10.32] - 2026-10-21

## [0.10.31] - 2026-10-20

- Release the coordinated baukit 0.10.31 train.

## [0.10.30] - 2026-10-20

- Release the coordinated baukit 0.10.30 train.

## [0.10.29] - 2026-10-15

## [0.10.28] - 2026-10-14

## [0.10.27] - 2026-10-14

## [0.10.26] - 2026-10-13

## [0.10.25] - 2026-10-13

## [0.10.24] - 2026-10-13

## [0.10.23] - 2026-10-12

## [0.10.22] - 2026-10-12

## [0.10.21] - 2026-10-12

## [0.10.20] - 2026-10-12

## [0.10.19] - 2026-10-11

## [0.10.18] - 2026-10-11

## [0.10.17] - 2026-10-11

## [0.10.16] - 2026-10-11

## [0.10.15] - 2026-10-11

## [0.10.14] - 2026-10-11

## [0.10.13] - 2026-10-10

## [0.10.12] - 2026-10-10

## [0.10.11] - 2026-10-10

## [0.10.10] - 2026-10-10

## [0.10.9] - 2026-10-10

## [0.10.8] - 2026-10-09

## [0.10.7] - 2026-10-09

## [0.10.6] - 2026-10-09

## [0.10.5] - 2026-10-08

## [0.10.4] - 2026-10-08

## [0.10.3] - 2026-10-08

## [0.10.2] - 2026-10-08

## [0.10.1] - 2026-10-08

## [0.10.0] - 2026-10-08

## [0.9.0] - 2026-10-07

## [0.8.0] - 2026-10-07

## [0.7.4] - 2026-10-06

## [0.7.3] - 2026-10-05

## [0.7.2] - 2026-10-04

## [0.7.1] - 2026-10-04

## [0.7.0] - 2026-10-04

### Changed

- Use caret requirements for third-party Rust dependencies so products can take compatible
  updates. Keep Baukit crate versions exact.

### Fixed

- Select aws-lc-rs for sqlx TLS so rustls has one crypto provider. Products
  must use sqlx `tls-rustls-aws-lc-rs` instead of `tls-rustls`, including dev
  dependencies, and disable the `ring` default in testcontainers and
  testcontainers-modules.

## [0.6.0] - 2026-10-02

### Changed

- Moved to reqwest 0.13 with its `rustls` backend. HTTPS clients now verify servers against the
  operating system's trust store through rustls-platform-verifier instead of the bundled
  webpki roots, so a container image needs CA certificates (distroless `cc` ships them). The
  TLS crypto provider is aws-lc-rs instead of ring.

## [0.5.2] - 2026-09-30

### Added

- Pending receipts record their owner. Migration
  `0004_baukit_push_pending_receipt_owners.sql`
  (`POSTGRES_PUSH_PENDING_RECEIPT_OWNERS_MIGRATION_SQL`) adds a non-null
  `owner_id` column to `push_pending_receipts`, and its header shows the owner
  foreign key with `ON DELETE CASCADE`. Erasing an owner now removes the device
  tokens their pending tickets hold at once instead of up to 24 hours later.
- Add `PendingReceiptStore::erase_owner`, implemented by
  `PostgresPendingReceiptStore` and `MemoryPendingReceiptStore`, and
  `erase_owner_pending_receipts`, which takes any `PgExecutor` for the
  product's erasure transaction.

### Breaking

- `PendingReceipt` has a new `owner_id` field.
- `PendingReceiptStore::record_accepted` and `accepted_receipts` take the
  owner as their first argument.
- `PendingReceiptStore` has a new required method, `erase_owner`. Custom
  implementations must add it.
- Migration `0004` deletes every pending ticket recorded before it runs. A
  dead token among them is reported again by the next send to it.

## [0.5.1] - 2026-09-29

### Added

- Add `DeliveryClaimStore::purge(before, limit)`, which deletes one batch of
  claims for local dates before `before`, oldest date first, and returns how
  many went. `PostgresDeliveryClaimStore` runs `purge_delivery_claims` on its
  pool, and `MemoryDeliveryClaimStore` purges in the same order, so scheduled
  purge jobs no longer need a product repository method or a store they cannot
  fake in tests.

### Breaking

- `DeliveryClaimStore` has a new required method, `purge`. Custom
  implementations must add it.

## [0.5.0] - 2026-09-28

### Added

- Add the `DeviceRegistry` port with `register`, `rotate`, `unregister`,
  `list_for_owner`, `invalidate`, and `erase_owner`, plus the provided
  `invalidate_dead_tokens`, which removes every `DeviceNotRegistered` token
  from a send's outcomes in one call. A token registered again after the send
  survives. Registering a token another owner holds moves it. Each owner keeps
  at most `DEFAULT_DEVICES_PER_OWNER` (10) devices; a registration over the cap
  evicts the least recently registered, tie-broken by `created_at` and then the
  token, and never the device being registered. `rotate` removes the
  predecessor first, so it never evicts another device.
- Add `DeviceToken`, whose `Debug` output is redacted, `DeviceTimeZone`,
  `DevicePlatform`, `DeviceRegistration`, `RegisteredDevice`,
  `RegistrationOutcome`, `dead_tokens`, `PushValidationError`,
  `PushStoreError`, `PushStoreFuture`, `MAX_DEVICE_TOKEN_LENGTH` (512), and
  `MAX_DEVICE_TIME_ZONE_LENGTH` (64). No error text carries a token.
- Add the `DeliveryClaimStore` port with `claim` and `release`, keyed by
  `DeliveryClaim` (owner, local date, `DeliveryKind`), for scheduled senders.
  It is separate from the registry, so event-driven senders ignore it.
- Add the `sqlx-postgres` feature with `PostgresDeviceRegistry` over
  `POSTGRES_PUSH_DEVICES_MIGRATION_SQL` and `PostgresDeliveryClaimStore` over
  `POSTGRES_PUSH_DELIVERY_CLAIMS_MIGRATION_SQL`. Both constants are available
  without the feature. Registration runs under a per-owner advisory lock, so
  concurrent registrations cannot overshoot the cap. Add
  `erase_owner_push_devices`, `erase_owner_delivery_claims`, and the batched
  `purge_delivery_claims`.
- Add `MemoryDeviceRegistry` and `MemoryDeliveryClaimStore` behind
  `test-support`.
- `baukit-push` now depends on `chrono` and `uuid`.
- Add deferred receipt polling. `PushTicketId` (1 to
  `MAX_PUSH_TICKET_ID_LENGTH` (128) bytes of visible ASCII) names an accepted
  notification. The `PushReceiptSource` port returns settled `PushReceipt`
  values per ticket, and `ExpoPushSender` implements it, splitting requests at
  `MAX_RECEIPT_BATCH_SIZE` (1000, Expo's limit). The `PendingReceiptStore` port
  records `PendingReceipt` values (ticket, token, `sent_at`), takes a bounded
  due batch and moves it back by `RECEIPT_POLL_DELAY` (15 minutes), deletes
  settled tickets, and purges tickets older than `RECEIPT_RETENTION` (24
  hours). Its provided `record_accepted` records every accepted outcome of a
  send. `poll_pending_receipts` takes one due batch, fetches receipts,
  invalidates `DeviceNotRegistered` tokens with each send's own `sent_at`,
  deletes the settled tickets, and returns a `ReceiptPoll`; failures are a
  `ReceiptPollError`. `accepted_receipts` is the filter behind
  `record_accepted`. There is no scheduler; products drive the poll from their
  job runner.
- Add `PostgresPendingReceiptStore` behind `sqlx-postgres` over
  `POSTGRES_PUSH_PENDING_RECEIPTS_MIGRATION_SQL`, and `MemoryPendingReceiptStore`
  behind `test-support`. `FakePushSender` implements `PushReceiptSource` and
  gains `settle_receipt` and `receipt_requests`.

### Changed

- **Break:** `PushMessage::token` and `PushOutcome::token` are `DeviceToken`
  instead of `String`, so their `Debug` output redacts the token.
  `PushMessage::new` takes a `DeviceToken`. `FakePushSender::reject` and
  `accept_without_receipt` take a `DeviceToken`, and
  `FakePushSender::dead_tokens` returns `Vec<DeviceToken>`. `dead_tokens` no
  longer skips invalid tokens, since an outcome can no longer hold one.
- **Break:** `PushDeliveryStatus::Accepted` carries the provider's
  `PushTicketId`.
- **Break:** `PushValidationError` gains the `TicketId` variant.
- **Break:** `FakePushSender::fail_with` also fails receipt requests.

## [0.4.0] - 2026-09-12

## [0.3.0] - 2026-09-04

## [0.2.1] - 2026-09-03

## [0.2.0] - 2026-09-03

## [0.1.2] - 2026-09-01

## [0.1.1] - 2026-09-01

## [0.1.0] - 2026-08-25

### Added

- First public release of `baukit-push`.
