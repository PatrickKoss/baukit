# ADR 0032: Push goes through a provider-neutral port, device tokens move between owners only with an install secret, and scheduled pushes take a delivery claim

## Status

Accepted, 2026-11-27.

## Context

Products send reminders and alerts to phones. Expo is the provider today, but
domain code that names Expo would have to change with the provider. Expo also
confirms delivery late: the send returns a ticket, and the real result comes
from a receipt poll minutes later.

A device token is a bearer value. If any signed-in account could register a
token another account holds, it could take over that device's notifications.
Scheduled senders run on several workers, and two of them can pick the same
owner for the same daily reminder.

## Decision

`baukit-push` is opt-in. The generated backend does not include it.

- `PushSender` takes a batch of `PushMessage` values and returns `PushOutcome`
  values. `ExpoPushSender` is the only adapter. Above the port nothing names
  Expo. `PushDeliveryStatus` is `Delivered`, `Rejected(PushRejection)` or
  `Accepted(PushTicketId)`. `Accepted` means in flight and is never resent.
  `PushReceiptSource` and `PendingReceiptStore`, with
  `PostgresPendingReceiptStore`, poll tickets later, after `RECEIPT_POLL_DELAY`.
- `DeviceRegistry` stores tokens per owner. `PostgresDeviceRegistry` caps each
  owner at `DEFAULT_DEVICES_PER_OWNER` and evicts the oldest. `dead_tokens`
  picks `DeviceNotRegistered` tokens out of outcomes for removal.
- Each install sends a `DeviceInstallSecret` of 16 to 256 characters through
  `DeviceRegistration::with_install_secret`. The registry stores only its
  SHA-256 digest. `takeover_decision` returns `Keep`, `Move`, `MoveLegacy` or
  `Refuse`. A token held by another owner moves only when the registering
  owner presents the same secret. A row without a digest moves as before and
  logs a warning. `Refuse` surfaces as
  `PushStoreError::TokenHeldByAnotherOwner`, which products answer with 409.
  `DeviceInstallSecret` does not derive `Debug`.
- A device whose session ended has no bearer. `push_sign_off_router` serves
  `POST /push/sign-off` without a login. `unregister_installation` removes the
  one device stored with the presented token and install secret, and compares
  the digests in constant time. An unknown device and a wrong secret get the
  same `204` as a removed one. The constructor takes the rate limit store, so
  the route cannot be mounted without a limit, and it refuses requests while
  that store is down.
- `DeliveryClaimStore`, with `PostgresDeliveryClaimStore`, keeps a scheduled
  push at most once per owner, local date and `DeliveryKind`. `claim` returns
  `Some(ClaimToken)` to the single winner. `release(claim, token)` frees it
  after a failed send only while that token still holds it, so a stale token
  releases nothing. `purge` deletes old claims in bounded batches.
- A send may still run while its owner is erased. The PostgreSQL store writes a
  pending ticket only while the owner has the device in `push_devices`. Claims
  and tickets are written under a per-owner lock that the erase functions take
  too. A row that the owner's foreign key refuses counts as not stored.
- Every owner may claim, because recipients of web push have no row in
  `push_devices`. The foreign key to the owner refuses a claim after the
  erasure. A product without that key opts in to a device check with
  `with_device_check`.
- Who gets notified, when, the copy, quiet hours and channels stay in the
  product.

The tables come from the reference SQL in `rust/crates/baukit-push/migrations/`,
as [ADR 0026](0026-reference-sql-migrations.md) describes.

## Enforced by

- `rust/crates/baukit-push/tests/registry_model.rs`:
  `a_token_moves_to_another_owner_only_with_its_install_secret`, and
  `postgres_registry_matches_the_memory_registry`, a proptest of the PostgreSQL
  registry against the in-memory one.
- `rust/crates/baukit-push/tests/sign_off.rs`: the equal answers, the limit,
  and no token or secret in logs and answers.
- `rust/crates/baukit-push/tests/postgres.rs`:
  `a_daily_claim_has_exactly_one_winner_until_released`,
  `old_claims_purge_in_bounded_batches`,
  `a_shared_token_ends_with_exactly_one_owner`,
  `concurrent_registrations_never_overshoot_the_cap` and
  `concurrent_pollers_take_disjoint_batches`.
- `rust/crates/baukit-push/tests/erasure.rs` and the TLA+ model `SendOnce`: no
  ticket outlives an erasure, and no claim does with the foreign key or the
  device check.
- `rust/crates/baukit-push/tests/telemetry_redaction.rs` checks that tokens do
  not reach logs.
- These run in the `rust-tests` gate step with `--include-ignored`.
- Nothing stops a product from calling Expo directly. The
  `rust-raw-http-client` ast-grep rule catches a raw `reqwest::Client`, but not
  a call through `baukit-egress`.

## Consequences

Products can swap providers behind `PushSender` and get takeover protection
and at-most-once scheduled pushes from the store. They must generate and keep
the install secret in the app's secure storage. Rows registered before
install secrets can still be taken over until their next registration. A sign-off
that arrives after the same device registered for another account removes the
new registration until the app registers again. Claims
grow one row per owner, kind and day, so products schedule `purge`.

## History

- 2026-08-25, `af6e2b4f`: baukit 0.1.0 shipped the push port and Expo adapter.
- 2026-11-25, `fdbfc03a`: token takeover became fenced by the install secret.
  Before that a token moved to any owner that registered it.
- 2026-11-25, `0e19e4a2`: `claim` returned `bool` before. It now returns a
  `ClaimToken`, and `release` needs that token.
- 2026-12-14: a device without a session can remove its own registration.
- 2026-12-21: `record` needs the registered device of the owner, and `claim` can
  check for one. Before that a send that ended after an erasure stored the
  owner's rows again.
