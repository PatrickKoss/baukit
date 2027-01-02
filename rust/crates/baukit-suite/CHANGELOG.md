# Changelog

## [Unreleased]

## [0.56.0] - 2027-01-02

## [0.55.0] - 2026-12-31

### Added

- `platform::member_copy` behind the feature `member-copy` keeps a copy of who may use the product in which hub organization. An event stores a request, and a job reads the hub after the commit. `test-support` adds `FakeDirectory`. New metrics: `platform_member_reads_total`, `platform_member_requests_oldest_age_seconds` and `platform_member_requests_checked_timestamp_seconds`. New alert: `BaukitMemberCopyBehind`.

## [0.54.0] - 2026-12-31

### Breaking

- `SuiteLinkStore` has the required method `begin_system_transaction` for calls without an account session.
- `PostgresEntitlementCache::new` takes the erasure store, `without_accounts` replaces it for products without sign-in, and `with_erasure_fence` is removed. The middleware that inserts `SuiteUser` must open `with_write_fence`.
- `DeliveryLease.attempt` is renamed to `DeliveryLease.claim`.
- `SuiteApi` has the required method `registered_peer`.
- `SuiteStoreError::Refused` is new (routes answer 403 `forbidden`, jobs do not retry).
- Breaking: the suite protocol lists the error code `unavailable`, which the middleware around the suite routes already sends. `SUITE_ERROR_CODES` and the OpenAPI `SuiteErrorCode` schema have it too. A client that matches every code needs a branch for it.

### Added

- Hub event helpers: `KnownSubjects` drops `entitlements.changed` for unknown accounts, `deliver_erasure_receipt` reports erasures to the hub (treating an already closed erasure as delivered), `HubPreferences` reads account notification settings while refusing older revisions, and `Acknowledge` handles events that need no further work.
- Hub events, peer events and peer revokes count in `webhook_requests_total`.

### Fixed

- A delivery that reports late no longer sets `last_failure_at` back to an older time.
- Approving a link again after a lost answer no longer revokes the new link at the peer.

## [0.53.0] - 2026-12-29

### Changed

- **Breaking:** The CreditSpend trace spec requires `order` (`settle_first` or `run_first`) in `CreateJob` lines and `attempt` in `Settle` lines. With `run_first` it accepts one run while the settle is open, and a second delivery of a paid job without a new settle.
- **Breaking:** `CreditsError::CoolingDown { retry_after }` is new. It says that the client sent nothing to the hub, and for how long that lasts. Before, a cooldown was `CreditsError::Unavailable`, which also covers a lost answer.
- **Breaking:** `Credits::reserve` with the key of a finished hold tells whether the user paid. A settled hold answers `CreditsError::AlreadySettled { charged }`, whose text is now `credits_reservation_settled`. A released hold answers the new `CreditsError::AlreadyReleased` with the text `credits_reservation_released`. Before, both were `AlreadySettled` with the text `credits_reservation_finished`.
- A suite route whose store is down or too slow, or whose rate limiter fails, writes one ERROR line, `request answered as unavailable` with the cause. The lines `Suite store unavailable` and `Suite request failed` are gone for these answers.
- The text of `PayloadError` no longer repeats the event type, a key or the decoder's message. Read them from the variant.

### Fixed

- An event is no longer lost when another delivery gives back the first probe of a disabled link at a later time. A delivery now waits when the next probe is due within `SUITE_PROBE_RESULT_WAIT` (5 minutes). Before, it ended with `suite_link_disabled`.
- `PostgresPlatformInbox::purge_received_before` returns an error after 5 minutes without an answer from the database, for example while another session locks the table. Before, the maintenance job could wait without an end.
- `SuiteStoreError` and the log lines of the suite show the SQLSTATE, table and constraint of a database error instead of its message, which can hold values of a row.
- An erasure that fails at the owner lock returns the error of PostgreSQL. Before, it returned `sqlx::Error::Protocol`, and the log did not name the cause.
- The log line `Suite job service failed` names the cause in `error`, without stored data. A job payload that does not parse logs the kind of the error.
- The log lines "Suite request failed", "Suite cleanup failed" and "Skipping corrupt suite erasure revoke" no longer contain the text of unreadable stored data. The last one names the link.
- The log lines "Suite erasure revoke failed", "Suite erasure link lookup failed" and "Skipping suite emission" name the cause, without values of a row.
- Routes that need a signed-in person send `WWW-Authenticate: Bearer` when nobody is signed in.
- The spans of the suite log no text of a stored row or a payload. `SuiteStoreError::InvalidData` names the column and the link, or the field and the job.
- A rate limiter that fails writes the WARN line `suite rate limiter failed` with its cause.

## [0.52.0] - 2026-12-25

### Breaking

- Breaking: suite protocol, `POST /suite/authorizations`. The web client of this release sends `automatic: true` for an approval that the user did not click. A server of an earlier release refuses a request with that field, so update the server before the web app. Requests of older clients work as before.
- `AuthorizationRequest` has the field `automatic`. Set it to `false` in Rust code that builds the struct. In JSON it is optional and means `false`.
- `EntitlementCache` has the new required methods `stored` and `require_revision`. `retained` has a default that calls `stored`. `store_after` and `store_after_in_context` take `Option<&StoredEntitlement>` in place of `Option<&EntitlementSnapshot>`.
- `AccountPlan::evict_organization` takes the revision of the event.
- `EntitlementEventHandler` answers a `seat.changed` event for another product with 422 and does not pass it to the product's handler. Before, the handler had to compare the product itself.

### Changed

- The suite job handler no longer writes `Suite job failed`. Its span still names the code of a failed call at WARN. The job runner writes one line for each failed attempt, with the same code in `error_code`.
- The SuiteLink trace spec accepts a closing `Settled` line. The test driver writes it, services do not.
- The hourly cleanup revokes a link that nobody used for 7 days and tells the peer. Before, it deleted the row, and the other app still showed the link. The row goes 30 days later. `SuiteCleanupOutcome::unused_links` counts the links that were revoked.
- The peer client of `DefaultSuitePeer` names the hosts of the configured peers in telemetry.

### Fixed

- An account erasure or the hourly cleanup no longer deadlocks with a requeue of failed suite jobs or a cancellation by key prefix. Both deletes locked the jobs of a link in the order in which PostgreSQL found them, and one side could fail with a database error. They now lock in the order of the ids, like every call of `baukit-jobs` that changes several jobs.
- A paid hub answer that was under way when a plan ended no longer brings the plan back. When a free and a paid answer meet and nobody can tell which is newer, the cache keeps an expired row and the read asks the hub again.
- A cached free row that gets the same content again counts as a new row. Before, a held paid answer could replace it.
- A held organization summary no longer undoes a suspension. Before, that could last 60 seconds plus the length of the hub call. The event now leaves an expired row at its revision instead of deleting the row.
- A read that ends after an erasure no longer creates an entitlement row for the erased subject when the cache has an erasure fence.
- The cleanup ends when PostgreSQL gives no answer to a statement for 5 minutes, and the next one starts an hour later. `run_hourly_cleanup` also goes on after a panic. Both count in `suite_cleanup_failures_total`.

### Added

- `EventWriteGuard` keeps a product's own `PlatformEventHandler` from writing rows for an erased person. It locks all people of an event at once, skips the erased ones and lets the rest through. A person who comes back gets rows from events after the erasure. The product says with `SubjectAccounts` who has an account.
- `StoredEntitlement` and `RowVersion` tell a cached row from a later one with the same content. `PostgresEntitlementCache` uses `xmin`, so there is no migration. The database login needs `SELECT` on the whole table `platform_entitlement_cache`.
- `tests/entitlement_cache_vs_fake.rs` holds `InMemoryEntitlementCache` equal to `PostgresEntitlementCache` on generated command streams.
- `POST /suite/authorizations` accepts `automatic: true` for an approval the user did not click. It answers 409 `suite_link_account_mismatch` and stores no code when the hint is missing or does not name the signed-in account. A request without the field behaves as before.
- `ReqwestSuitePeerClient::from_config(&config)` builds a client whose telemetry names the hosts of the configured peers. A client from `new` shows them as `user-chosen`.
- `From<sqlx::Error>` for `SuiteStoreError`.

### Security

- An unsigned or wrongly signed call to the event route answers the same for a known and an unknown link. Before, the two counted against different rate limits, which showed whether a link exists. Only signed calls count against the limit of the link, so the service checks that limit after the signature. The router puts no limit in front of this route. Mount it inside the rate limiter of the product.

## [0.51.4] - 2026-12-23

### Changed

- The SuiteInbox, SuiteLink and MembershipCache traces report a lost event with `baukit_trace::report_lost_events`. Before, SuiteInbox logged a warning that `trace-e2e.sh` did not notice, and the other two dropped the event silently.

### Fixed

- A product call that ended the lent transaction and returned `Ok` makes the suite function fail, also when it sent `COMMIT` or `ROLLBACK` as SQL text. Nothing of it is stored, except what a `COMMIT` of the product stored. This holds for `SuiteEventApplier`, `SuiteReplaySource`, `SuiteIdentitySource` and `SuiteErasureOwnerLookup`. Before, an event could be recorded as received although its product write was rolled back, so the peer did not send it again.
- `PostgresPlatformInbox::receive` answers `Unavailable` when a handler returned `Ok` after a failed database statement. Before, it answered `Applied` although PostgreSQL had rolled the receipt back, so the hub did not send the event again. The same holds for a handler that ended the transaction. When the handler sent `COMMIT`, the receipt is stored with its writes, so the hub's next attempt counts as a duplicate.
- A deferred delivery, or one that fails before it reaches the peer, no longer uses up the link's probe. The next attempt sends the event instead of failing the job.
- An event is no longer lost when the process stops during the probe of a disabled link, when the deferral cannot be stored, or when another job holds the probe. Jobs wait for the probe's result, at most `SUITE_PROBE_RESULT_WAIT` (5 minutes).
- When a savepoint of a suite link function fails or its future is dropped, the caller's transaction stays open. Before, sqlx ended it, and later writes on the same transaction were stored one by one, also after `rollback()`. These functions need an open transaction and return a database error on an idle connection.
- `PostgresSuiteEventOutbox` calls `SuiteIdentitySource::identity_in_transaction` once per link and call instead of once per event. All events that one call queues for a link carry the same subject.
- A late `entitlements.changed` event no longer recreates the row of an erased subject when the cache is built with `PostgresEntitlementCache::with_erasure_fence(erasure_store)`. A product with accounts has to add this call. The entitlement subject must be the erased subject or be returned by `ProductErasure::further_subjects`.
- An account that buys after a time without a plan, or becomes active again, gets its plan. Before, every free answer after the 60-second free snapshot expired raised the cached revision, so the hub's answer counted as outdated: reads answered 503 and `entitlements.changed` was rejected until the hub's revision caught up. Rows with a revision that is too high recover with the next event or read. A paid answer that arrives late no longer replaces a free one, and a late free answer no longer replaces a new plan. A custom `EntitlementCache` must implement `store_after` and `store_after_in_context` to get this fix.
- A decimal with 16 or 17 digits keeps its exact value when an event payload is read from JSON or from the database. Before, a build without `baukit-test` could read it one step off.

## [0.51.3] - 2026-12-20

## [0.51.2] - 2026-12-20

## [0.51.1] - 2026-12-19

## [0.51.0] - 2026-12-18

## [0.50.0] - 2026-12-17

## [0.49.3] - 2026-12-17

## [0.49.2] - 2026-12-16

## [0.49.1] - 2026-12-16

## [0.49.0] - 2026-12-15

- Breaking: `HubClient::report_erasure(erasure_id, report)` replaces `report_erasure_completed(erasure_id)`. It sends `POST /platform/v1/erasures/{erasureId}/receipts` with `{"state": "completed"}` for `ErasureReport::Completed` or `{"state": "failed", "errorCode"}` for `ErasureReport::Failed { error_code }`, and returns the hub's `ErasureReceipt`. The old method posted to `/completion`, which the hub does not have, so every report got 404. A test now checks every `HubClient` request path, method, query, `Idempotency-Key` header and body against `fixtures/platform-api/v1/openapi.json`.
- `HubRequest::post_empty` builds a POST without a body. `HubCredits::release` uses it and no longer sends `{}`, because the contract's release route has no request body. `HubCredits::reserve` and `report_erasure` no longer send an `Idempotency-Key` header, which the contract does not declare. The reservation key stays in the body, both routes are idempotent by contract, and both are still replayed once after a 401. A hub that ignores the body on release and that header, as the pinned contract describes, needs no change.

## [0.48.0] - 2026-12-14

- Breaking: `SuiteStoreError::Unavailable` is new. When PostgreSQL is down, has no free connection or refuses writes after a failover, the suite routes answer `503 suite_unavailable` with `Retry-After: 5` and `x-baukit-unavailable-scope: service`. They answered `500 internal_server_error` before. A statement timeout and a rate limiter that fails answer the same 503 without the scope header, and the job error of these failures is `suite_unavailable` instead of `internal_error`.
- The OpenAPI document lists the 503 on every suite route.
- `PlatformReceiver` sends `Retry-After: 5` with `503 platform_unavailable`.
- `PostgresSuiteErasure` passes `ProductErasure::further_subjects` of the wrapped product on.

## [0.47.1] - 2026-12-14

## [0.47.0] - 2026-12-14

- `SUITE_SECRET_RING` is the name of the key ring of the suite secrets, `suite`. A product whose rows already name another ring keeps its name.
- Fixed: the cleanup no longer deletes a link as unused when the product withheld its events, so `replay` still works after the account consents. The link stays until 365 days after its last withheld event, which is as far back as `replay` goes. `withhold_delivery` writes the time to the new column `suite_links.last_withheld_at`. Products must copy `013_suite_link_withheld.sql` (`SUITE_LINK_WITHHELD_MIGRATION_SQL`) and apply it before they deploy the new store code. See `docs/migrations/withheld-suite-links.md`.
- Fix: `GET /suite/authorizations/preview` and `GET /suite/links/callback` answer a bad query string with 400 and the error envelope, code `validation_failed`. They sent `text/plain`, which the OpenAPI document does not list.
- Fix: `PostgresPlatformInbox::purge_received_before` deletes at most `batch` receipts. PostgreSQL could run the limited `SELECT` inside `IN (...)` once per row, and one batch then deleted every old receipt.

## [0.46.0] - 2026-12-14

- `PostgresPlatformInbox` and `PostgresEntitlementCache` log the database error as `platform storage failed` at `warn`. They returned `platform_unavailable` before and dropped the cause. The text has the SQLSTATE and the constraint, never a value of a row.
- The README names the rights that `purge_received_before` needs: SELECT, DELETE, and UPDATE on one column.
- `HubCredits::release` succeeds for a hold that expired before. The hub answers with the status `expired`, which was read as an invalid answer, so a caller that retried never finished.
- Tests: `HubCredits` writes CreditSpend traces against a hub stand-in that loses answers. `models/CreditSpend` describes the order of reserve, enqueue, settle and run that charges a job once.
- Tests: the platform entitlement cache and its event handler write EntitlementReconcile traces, which `models/EntitlementReconcile` checks.
- `platform::purges` lists the purge of `platform_inbound_receipts` for the maintenance run.
- Breaking: `DeliveryAction::Withheld` is new, for an event the product holds back, for example because consent is missing. The outbox row ends `succeeded` with `last_error = 'suite_delivery_withheld'` (`SUITE_DELIVERY_WITHHELD`), `suite_deliveries_total` counts the outcome `withheld` and the link stays as it is. `SuiteDeliveryRunner::withhold` and `SuiteLinkStore::withhold_delivery` are new required methods. See `docs/migrations/withheld-suite-events.md`.

## [0.45.0] - 2026-12-13

- Breaking: managed data keys seal the link secrets and PKCE verifiers. `SuiteSettings::new`, `SuiteSettings::with_catalog`, `SuiteConfig::validate_for` and `SuiteServiceConfig::keys` take `ManagedKeys` instead of a `CredentialCipher`. `SuiteSecretRows` seals the rows again during a rotation. `EncryptedPayload` gains `ring`, and its `record_id` is no longer optional. `SuiteStoreError::DataKeyGone` and `SuiteServiceError::Keys` are new. Five new migrations add the rings, the foreign keys to the data keys and their indexes, and delete the links and link requests from before. See `docs/migrations/managed-data-keys.md`.
- Breaking: the reseal of v1 secrets is gone, because the rotation covers every older key. `SuiteDeliveryService::reseal_legacy_secrets`, `SUITE_RESEAL_BATCH`, `LegacySecret`, `LegacySecretKind` and the fields `resealed_secrets` and `unreadable_secrets` of `SuiteCleanupOutcome` are removed.
- Breaking: `PlatformConfig::receiver_secret`, `PlatformConfig::previous_receiver_secret` and the secrets `PlatformReceiver::new` takes are `LiveSecret`s. The receiver reads the pair on every request from one reload, so a rotation needs no restart. The previous secret may equal the current one, which is its value outside a rotation. An empty secret fails when the configuration loads.
- Breaking: `HubClientConfig::client_auth` replaces `client_secret` and takes any `baukit_auth::client_auth::ClientAuth` but `none`. The old field sent the secret in the form, which is `client_secret_post`. The `platform` feature enables `baukit-auth/client-auth`. See `docs/migrations/oauth-client-auth.md`.
- Breaking: `HubClientConfig::token` is a `LiveSecret`. Each request reads the current value, so a rotated service token needs no restart.
- `HubAccountPlan::credits` returns an empty wallet for an account the hub does not know yet or has deactivated, as `refresh` returns the free plan. It answered 503 before, so `GET /me/credits` failed for every user who had never opened the hub.
- `PlatformOpenApi` documents the event envelope that `/platform/inbound` accepts and its size limit. The body schema was empty.

## [0.44.0] - 2026-12-12

## [0.43.2] - 2026-12-12

## [0.43.1] - 2026-12-12

## [0.43.0] - 2026-12-11

- Fix: `PostgresSuiteEventOutbox` enqueues events for a disabled link once its probe is due, so the next event becomes the probe delivery. Since 0.32.0 `can_enqueue` rejected the link the SQL had admitted, and a disabled link never got a probe.
- The `postgres` feature enables `baukit-core`, which the event outbox reads its clock from, so `--no-default-features --features postgres` builds again.
- `PlatformOpenApi` documents the `ErrorEnvelope` body of every `/platform/inbound` error response.
- Breaking: `PlatformClock` and `SystemPlatformClock` are removed in favour of the `baukit-core` `Clock`. `SuitePorts` adds `type Clock` and `type SecretRng`, and `SuiteDependencies` adds `clock` and `secret_rng`. Link secrets come from the `SecretRng`. `PostgresSuiteEventOutbox` gains a clock type parameter and `with_clock`. See `docs/migrations/clock-and-rng-ports.md`.
- Tests: a model-based test drives sends, commits, cancels and purges against the PostgreSQL inbox and writes SuiteInbox traces.
- Runtime assertion from `models/SuiteInbox`: `PostgresPlatformInbox` checks `suite.inbox.exactly_one_effect` before it hands an event to the handler. A failure increments `baukit_assertion_failures_total` and logs an error; it does not change the result.

## [0.42.0] - 2026-12-11

- `baukit-trace` is a required dependency without default features. SuiteLink steps and MembershipCache replica and hub steps emit protocol span events in every build. SuiteLink carries the `ok` and `returned` flags, MembershipCache the model role and membership flag. Request hashes, link ids, organizations and subjects stay in the trace file.

## [0.41.1] - 2026-12-08

## [0.41.0] - 2026-12-07

## [0.40.0] - 2026-12-06

## [0.39.0] - 2026-12-05

## [0.38.0] - 2026-12-04

- `OrganizationRole` implements `utoipa::ToSchema`.
- With the `trace-validation` feature, `HubOrganizations` reads the hub's Lamport clock from the answer's `tracestate` in `subject_organizations_traced`. Other builds ignore the header.
- With the `trace-validation` feature, the link service logs SuiteLink trace events through `SuiteLinkTrace`, set with `PostgresSuiteBuilder::link_trace`. Suite requests then carry the Lamport clock in `tracestate`, and answers carry it in `baukit-trace-clock`. Without the feature it does nothing.

## [0.37.0] - 2026-12-03

- Adapter, service and job handler spans record errors at WARN (`err(level = "warn")`) instead of ERROR. A failed request now writes one ERROR line, from the HTTP response. A failed job attempt writes the existing `Suite job failed` WARN line; the job store keeps the failure and retries it.
- Add `HubClient::report_erasure_completed(erasure_id)`, which sends `POST /platform/v1/erasures/{erasureId}/completion` with `{"productId"}` and the erasure id as `Idempotency-Key`. `docs/platform/platform-receiver.md` documents the hub contract.
- The router mounts the signed routes as `/suite/inbound/{linkId}` and `/suite/links/{remoteLinkId}/revoke`, the names `SuiteOpenApi` documents, instead of `{id}`. A product test that matches OpenAPI paths to router templates no longer has to rewrite them. A test now fails when any router template and its OpenAPI path differ.

- With the `trace-validation` feature, `HubAccountPlan` and `MembershipEvictionHandler` log MembershipCache trace events (`CachedRequest`, `StartRead`, `FinishRead`, `DeliverEvent`), and `MembershipHubTrace` logs `Remove` and `ChangeRole` for a hub stand-in. `PlatformReceiver` reads the Lamport clock from the delivery's `tracestate` onto `PlatformEvent::trace_clock`. `OrganizationGrants` gains `subject_organizations_traced`, whose default body returns the page with no clock, so existing implementations compile unchanged. Without the feature all of it is a no-op.

- With the `trace-validation` feature, `PostgresPlatformInbox` logs SuiteInbox trace events into `baukit_trace_events`: `PreRead` and `Commit` from `receive`, `Cancel` when a request that passed its pre-read fails or is dropped before the receipt transaction commits, and one `Purge` per receipt `purge_received_before` deleted. A failed trace write is logged and never fails a request. The trace takes `baukit_trace_seq` from the baukit-jobs migration. `PostgresPlatformInbox::new` reads the trace from `BAUKIT_TRACE_DIR`, and `with_trace(SuiteInboxTrace)` replaces it. The receiver copies `x-suite-delivery-id` onto `PlatformEvent::trace_delivery`. Without the feature nothing changes.
- New `hub-stand-in` feature with `platform::hub_stand_in`: `SignedDelivery` builds a signed `/platform/inbound` delivery, and `InboxSendTrace` logs the hub's SuiteInbox `Send`. It is for tests and trace fixtures; products never enable it.

## [0.36.1] - 2026-12-02

## [0.36.0] - 2026-12-01

## [0.35.1] - 2026-12-01

## [0.35.0] - 2026-12-01

- Delivery sets the envelope `traceparent` to the current span, and ingest runs in a `suite ingest` span that links to the sender's trace.

## [0.34.1] - 2026-11-29

## [0.34.0] - 2026-11-29

- Breaking: every suite and platform port drops `#[async_trait]` and returns `impl Future + Send`, and the crate no longer depends on `async-trait`. The services take a `SuitePorts` bundle (`PostgresSuitePorts` in `compose`), `PostgresSuite` and its builder are generic with typestate setters, and new aliases name the results (`PostgresSuiteModule`, `PostgresSuiteDelivery`, `SuiteWorker`). `PlatformEventHandler` gains `type Prepared`, `PlatformConfig::credits` returns the `PlatformCredits` enum, and `EitherHandler` picks between two handlers at runtime. `PlatformReceiver`, `Entitlements`, `HubAccountPlan`, `TicketVerifier`, `HubClient` and the other platform types take their ports and clocks as type parameters. See `docs/migrations/generic-ports.md`.

## [0.33.0] - 2026-11-28

- `SuiteConfig`, `PeerUrls`, `PlatformConfig`, `StandaloneEntitlements` and `HubClientConfig` derive `Serialize` for the `baukit-config` default layer. Secret fields are `#[serde(skip_serializing)]`. A product whose `Default` sets `suite.identity_claim` keeps it when one `SUITE__*` key is set.

- Breaking: metric names are fixed instead of prefixed with the app id. `{app_id}_suite_deliveries_total` is now `suite_deliveries_total`, `{app_id}_suite_events_ingested_total` is `suite_events_ingested_total` and `{app_id}_suite_emission_skipped_total` is `suite_emission_skipped_total`. `SuiteServiceConfig` and `SuiteContext` drop `metric_prefix`, and `PostgresSuiteEventOutbox::new` drops its last argument. Update queries and dashboards that used the old names. `suite_deliveries_total{outcome="deferred"}` is now registered at zero on startup.

## [0.32.0] - 2026-11-27

- Delivery jobs carry the peer app as `concurrency_key` (`suite_delivery_concurrency_key`), and `default_worker_config` sets `max_per_key` to `SUITE_DELIVERY_MAX_PER_KEY` (1). Needs `baukit-jobs` migration 0006.
- `TicketVerifier` keeps its keys in `baukit_auth::KeySetCache` with metric source `ticket` and a 5 second refresh cooldown. Known keys keep verifying for an hour while the key endpoint is down, and no caller waits on a refresh.
- Hub tokens come from a single-flight `StaleCache` with a 5 second failure cooldown. `HubRequest` decides replay after a 401. GETs, `HubRequest::idempotent` and requests with an `Idempotency-Key` replay once; `HubRequest::post` never does. `HubClient::post_json` is gone; use `send_json`. An open egress breaker maps to `HubError::CoolingDown { retry_after }`.
- Breaking: `Entitlements::current`, `has_entitlement` and `has_tier` return `EntitlementError`. While the hub fails, `Entitlements::read` serves the last snapshot until `grace_until` with `stale: true`. After that it returns `EntitlementError::Unavailable { retry_after }`, which converts to a 503 with `Retry-After`. `EntitlementCache` gains `retained`. `EntitlementSourceError::CoolingDown` carries a source's own delay.
- Breaking: delivery failures count per attempt in the store, against `SUITE_CIRCUIT_FAILURES`, instead of per terminal job in a SQL trigger. Disabled links get probe deliveries after 1 hour, doubling up to 24 hours. Apply `SUITE_DELIVERY_PROBES_MIGRATION_SQL` (`006_suite_delivery_probes.sql`), then `SUITE_VALIDATE_LINK_CHECKS_MIGRATION_SQL` (`007_suite_validate_link_checks.sql`), which validates the link checks 006 adds `NOT VALID`. An open egress breaker defers the job with `JobError::deferred` and does not count. `SuiteLinkStore` gains `claim_probe`, `SuiteLink` gains `next_probe_at` and `failed_probes`, `delivery_preflight` and `after_delivery` take `now`.
- The public link rate limiter also reads axum's `MockConnectInfo<SocketAddr>`, as the `ConnectInfo` extractor does, so tests that add `MockConnectInfo` no longer need a `map_request` layer that inserts `ConnectInfo`.

## [0.31.0] - 2026-11-26

- Breaking: link secrets and PKCE verifiers are sealed as credential-vault v2 records. Apply `migrations/005_suite_record_ids.sql` (`SUITE_RECORD_IDS_MIGRATION_SQL`) before deploying. `EncryptedPayload` gains `record_id: Option<Uuid>`; `None` opens through v1. See docs/migrations/boundary-hardening.md.
- `SuiteDeliveryService::reseal_legacy_secrets` re-seals v1 link and open request secrets as v2 records in batches. The hourly cleanup runs it, and `SuiteCleanupOutcome` gains `resealed_secrets` and `unreadable_secrets`. The `SuiteLinkStore` port gains `legacy_secrets_in_transaction` and `reseal_secret_in_transaction` with no-op defaults.
- Suite envelope validation reports `event_in_future` for an event more than the allowed clock skew ahead, the new `baukit-events` code. `SUITE_ERROR_CODES` and the shared fixture list it.
- Breaking: `StandaloneAccountPlan::new` takes an `OrganizationMembership` port; nobody is an organization member by default. See docs/migrations/suite-correctness-hardening.md.
- Breaking: the `<scheme>-dev` return URL needs `suite.allow_dev_scheme = true`.
- Breaking: peers sign the replay flag with `x-suite-signature-v2`; a replay flag without it is refused with 401.
- Membership caches evict on hub events; a hub read in flight during eviction is discarded.
- A reused event id with another type or time is a conflict, not a duplicate.
- Credits answers from the hub are checked against the request; a settled reservation is refused on replay.
- A free refresh replaces a cached paid plan. Organization grants use their own cache product key.
- Ticket `manageUrl` follows the same host and port rule as the TS client.

## [0.30.6] - 2026-11-26

## [0.30.5] - 2026-11-26

- Accept `<scheme>-dev://suite/linked` as a suite `start` return URL next to `<scheme>://suite/linked`. The template's `dev` build variant registers `<scheme>-dev` and builds its return from `appScheme()`, so every dev build got `suite_return_url_invalid`. Lookalikes such as `<scheme>-devx`, `<scheme>dev` and other apps' schemes stay rejected.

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

- BREAKING: chrono is replaced by jiff 1.0. Every suite and platform timestamp field (`occurred_at`, `received_at`, `created_at`, `updated_at`, `expires_at`, `consumed_at`, `revoked_at`, `last_*_at`), `PlatformEventDecoder::decode`, `SuiteDeliveryService::cleanup` and the store `now` arguments use `jiff::Timestamp`. `validate_replay_since`, `replay_earliest`, `SuiteReplaySource::replay_since` and `replay_earliest` fields use `jiff::civil::Date`. OpenAPI keeps `format: date-time` and `format: date` through utoipa's `jiff_0_2` feature. Wire timestamps print the fewest fractional digits needed, so `...T10:00:00.5Z` replaces `...T10:00:00.500Z`; both are RFC 3339 and inbound validation still requires RFC 3339. See the type mapping in `cli/CHANGELOG.md`.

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

- Security: the link queries select by owner in SQL (`WHERE id=$1 AND user_id=$2`). `SuiteLinkStore::link_for_update`, `revoke_in_transaction`, `record_delivery`, `complete_delivery`, `record_received_in_transaction` and `replay_retry_after` now take the owner id before the link id, and `PostgresSuiteEventOutbox` scopes the replay cooldown read and write by owner. A foreign link id returns `NotFound`. Before, these loaded or updated by id alone and the services compared the owner in Rust. Implementors of the port must add the parameter. `find_link` stays unscoped for peer-authenticated ingest and background delivery.

## [0.19.2] - 2026-11-08

## [0.19.1] - 2026-11-08

## [0.19.0] - 2026-11-07

- `compose::PostgresSuite::builder(pool, settings, limiter)` replaces the `SuiteComposition` copied into product bins (P1.10). It takes `SuiteSettings` (`new` parses the catalog JSON, `with_catalog` takes a parsed one) plus the identity, replay, applier and erasure owner lookup ports, and exposes `context`, `outbox`, `store`, `delivery`, `erasure`, `module()`, `module_with(applier)`, `api()`, `notifier()`, `erasure_notifier(links)`, `router(api)` and, with `jobs`, `worker(store)`, `worker_with(store, delivery, config)` and `default_worker_config()`.
- Security: `PostgresSuite::router` limits `GET /suite/links/callback`, `POST /suite/links/exchange` and `POST /suite/links/{id}/revoke` per client IP (`SuitePublicRateLimit`, default 60 per minute, burst 10, fail closed). Before, a product that merged the suite routes outside `baukit_ratelimit::layers` left them unlimited.
- Breaking: `adapters::http::router` is gone and `adapters::http::public_router` is private. Mount the suite with `PostgresSuite::router(api)` or `adapters::public_limit::limited_router(state, store, limit)`, so callback, exchange and revoke cannot be mounted without the per-IP bucket. `inbound_router` and `user_router` stay public.
- `LinkCompleteRequest` and `LinkCallbackQuery` redact the authorization code in `Debug` output.
- `PostgresSuiteLinkStore::find_link_for_owner` scopes by owner in SQL and runs failure accounting only for the owner's link; a foreign id returns `None` without a write.

## [0.18.3] - 2026-11-07

## [0.18.2] - 2026-11-06

- Breaking: `OrganizationSummary` gains the required `sso_connection_active` and `directory_sync_active`, read from the hub summary's `ssoConnectionActive` and `directorySyncActive` (Schlüsselbund C34.F, BK29). Struct literals must set both, and a summary without them is `HubError::InvalidResponse`.

## [0.18.1] - 2026-11-05

## [0.18.0] - 2026-11-05

- Breaking: `HubClientConfig` gains `token`, a hub `sbsvc_` platform service token sent as the bearer with no token request, no refresh and no retry after a 401, and `token_url` becomes optional (BK21). Validation requires exactly one of the static token and client credentials.

- Breaking: organizations are plan kit subjects (BK25). `require_feature(plan, subject, feature)` takes `impl Into<FeatureSubject>` and returns `FeatureGrant`. `Some(suite_subject)` and `None` still work as account subjects. `FeatureSubject::Member` checks the organization's grant once the hub confirms the membership, and `FeatureSubject::Organization` checks an organization-owned API token or worker with no suite subject. `FeatureSubject` is an Axum extractor that reads the `PlanOrganization` extension, the `X-Organization-Id` header and `PlanSubject`. `HubAccountPlan::with_organizations(grants)` enables it, and grants and memberships stay cached for `ORGANIZATION_CACHE_TTL_SECONDS` (60). `AccountPlan` gains `organization_refresh`, `organization_current` and `is_member`, which default to `organization_not_accessible`. `PlanError` gains `OrganizationNotAccessible` (403 `organization_not_accessible`) and `OrganizationIdInvalid` (400 `organization_id_invalid`). `AccountEntitlement` gains `organization`, which the account body omits. `GET /me/entitlement` with `X-Organization-Id` serves the organization's plan to a member.

## [0.17.1] - 2026-11-03

## [0.17.0] - 2026-11-02

## [0.16.0] - 2026-11-02

## [0.15.0] - 2026-11-02

- `catalog_feature_keys`, `feature_key_drift` and `assert_feature_keys_match` count keys from a plan's `organizationProducts` as well as `includedProducts`. A missing or `null` list grants nothing. The recorded catalog in `fixtures/plans/v1/` is the hub's at Schlüsselbund C23, which grants `hebkit.trainer` only to organizations, so a product that receives an organization-only key must now declare it.

## [0.14.1] - 2026-11-01

## [0.14.0] - 2026-11-01

- Breaking: `TicketClaims` gains `billing: Option<BillingClaim>`, the optional Schlüsselbund C18 claim with `BillingChannel` (`web`, `app_store`, `play_store`, `family`, `organization`, `promo`), `sold_by` for store plans and `manage_url` for web plans. The verifier used to reject the claim as unknown; it now accepts a valid one and rejects `null`, unknown fields, `soldBy` outside the stores and `manageUrl` outside `web` or without an HTTP(S) host. `TicketClaims` is not `#[non_exhaustive]`, so struct literals need `billing: None`. The train takes a minor bump.
- `platform` adds the plan kit: the `AccountPlan` port with `StandaloneAccountPlan` and `HubAccountPlan`, `PlatformTicketSource` and `VerifiedTicketSource`, `require_feature`, `PlanError` with the codes `suite_identity_missing`, `entitlements_unavailable`, `credits_unavailable` and `feature_not_entitled`, `account_plan_router` for `GET /me/entitlement` and `GET /me/credits` with `PlanSubject` and `AccountPlanOpenApi`, where the entitlement route always refreshes so it carries the `billing` claim that `PlatformTicketSource` requests with `includeBilling: true` (Schlüsselbund C27), and `feature_key_drift` and `assert_feature_keys_match` against the recorded hub catalog in `fixtures/plans/v1/`. `CreditBalance`, `CreditGrant` and `CreditPack` derive `ToSchema`.
- Breaking: `CreditBalance` reads the bucketed balance of Schlüsselbund C21: `suite_subject`, `wallet`, `revision`, `total`, `grant` with `available` and `expires_at: Option<i64>`, and `packs` with `available` and `expires_at`. `available`, `pools`, `CreditPool`, `grant.granted`, `grant.used` and `packs[].remaining` are gone, and a balance in the old shape fails as `HubError::InvalidResponse`. Products read `total` instead of `available` and `packs[].available` instead of `remaining`, and need the hub at C21 or later. The train takes a minor bump.

## [0.13.0] - 2026-10-31

- Breaking: `OrganizationSummary` gains `name: Option<String>`, the organization's display name. The struct is not `#[non_exhaustive]`, so struct literals and exhaustive patterns outside the crate need the new field, and the train takes a minor bump. Decoding still accepts a summary without `name` from a hub before Schlüsselbund C16.
- Add `HubOrganizations::organizations_for_subject` for `GET /platform/v1/accounts/{suiteSubject}/organizations`, returning `SubjectOrganizationPage` with `SubjectOrganization` items and `next_cursor`. It needs Schlüsselbund C16.
- `HubClient` path segments now percent-encode every byte except ASCII alphanumerics and `*-._`, so `|` in a suite subject goes out as `%7C`. The credit balance path changes accordingly; the hub decodes both forms.
- `members` docs cover membership products, where every active member counts.

## [0.12.2] - 2026-10-31

- Add `HubClient::get_json_with_query` for paged `/platform/v1` routes. It form-encodes query names and values and shares `get_json`'s cached token, single 401 retry and error mapping. `get_json` is unchanged.
- Add `HubOrganizations::members` for `GET /platform/v1/organizations/{id}/members`, returning `OrganizationMemberPage` with `OrganizationMember` items and `next_cursor`. Products no longer need their own client-credentials token for the seat directory.

## [0.12.1] - 2026-10-31

## [0.12.0] - 2026-10-30

- Add the `organization.updated` and `credits.changed` platform events from the hub contract. Breaking: `PlatformEventKind` gains `OrganizationUpdated` and `CreditsChanged`, so exhaustive matches need new arms, and handlers now receive these events instead of having them recorded as unknown. The decoder checks the envelope `userId` against each type's natural key, which is `organizationId` for organization updates.
- Add `HubClient` and `HubClientConfig` for `/platform/v1` calls with a cached client-credentials token. The client refreshes a token 30 seconds before expiry, or at half its lifetime when that is shorter, and retries once after a 401.
- Add the `Credits` port with reserve, settle, release and balance, `ZeroCostCredits` for standalone mode, `HubCredits` for the hub, `CreditsError` for the hub credit error codes and `PlatformConfig::credits`.
- Add the `OrganizationDirectory` port and `HubOrganizations` for `GET /platform/v1/organizations/{id}`.

## [0.11.3] - 2026-10-28

## [0.11.2] - 2026-10-28

## [0.11.1] - 2026-10-24

## [0.11.0] - 2026-10-22

- Clarify that handlers overriding `prepare_at` must delegate `prepare` to it.

- Keep entitlement events retryable when a custom inbox skips preparation. Pass the receiver clock to `PlatformEventHandler::prepare_at` for deterministic free-cache deadlines.
- Document that erasure removes revision cursors and products must filter late events for erased subjects.

- Add per-peer hosted `authorize_url` overrides with config and registry validation. The full path and suite protocol query parameters are preserved.
- Breaking: `PeerUrls`, `PeerRegistrySettings` and `SuiteConfig` are non-exhaustive. Replace external struct literals with `PeerUrls::new`, `PeerRegistrySettings::default` and their builders, or mutate defaults. `ActivePeer` gains `authorize_url: Option<url::Url>`, parsed during registry validation. This requires a minor release.
- Add the read-only `SuiteLinksRead` service port, implemented by `SuiteLinkService`.
- Apply job migration 0004 in PostgreSQL fixtures for the store's new key columns.
- Add read-through entitlement refresh with per-subject single-flight, explicit free fallback, transactional cache erasure and batched receipt retention. Configure the hub source and event prefix, prepare pulls before receipt transactions, and keep cached ticket verification available during JWKS refresh.
- Revise the unreleased platform API: public event context constructors, `PlatformEventDecoder`, `PlatformEventHandler::prepare`, cache revision and erasure methods, a required source for hub reads, `EntitlementSourceError`, and detailed configuration errors from `ticket_verifier`.
- Add the optional `platform` feature with typed hub events, a signed receiver, transactional PostgreSQL receipts, entitlement caches, standalone reads and a cached Ed25519 ticket verifier.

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

- Check erasure admission before notifying peers. Old-key replays after re-onboarding, fenced sessions, invalid keys and foreign keys leave the current profile's suite links intact.

## [0.10.19] - 2026-10-11

## [0.10.18] - 2026-10-11

## [0.10.17] - 2026-10-11

## [0.10.16] - 2026-10-11

## [0.10.15] - 2026-10-11

## [0.10.14] - 2026-10-11

## [0.10.13] - 2026-10-10

- Export the sorted suite error codes from the same definition as the Rust mappings and OpenAPI enum.
- The OpenAPI `lastFailureCode` enum on suite link delivery status is now `SuiteErrorCode` with every value in `SUITE_ERROR_CODES`, replacing the ten-value `SuiteDeliveryFailureCode`. Generated clients with an exhaustive map over it need entries for the added codes.

## [0.10.12] - 2026-10-10

## [0.10.11] - 2026-10-10

## [0.10.10] - 2026-10-10

- Export `SUITE_JOB_TYPES` for products to pass to `PostgresJobStore::retain_kinds`.
  This keeps suite delivery and revoke history until suite cleanup removes it
  after 30 days, even when generic job cleanup uses a shorter cutoff.

## [0.10.9] - 2026-10-10

## [0.10.8] - 2026-10-09

## [0.10.7] - 2026-10-09

- Breaking: Add `SuiteStoreError::QuotaExceeded { retry_after_seconds }` for applier quotas that reset. Exhaustive matches need a new arm. Inbound returns 429 `suite_quota_exceeded` with `Retry-After` of at least one second. Permanent owner caps keep returning `Capped`.

## [0.10.6] - 2026-10-09

## [0.10.5] - 2026-10-08

## [0.10.4] - 2026-10-08

## [0.10.3] - 2026-10-08

- Keep hourly cleanup alive after storage errors. Log each failure and count it in `suite_cleanup_failures_total`.
- Guard cleanup across replicas and lock affected owners before links and jobs. Add `003_suite_lock_order.sql` to record failed jobs without locking links, then account for failures before health reads and writes.
- Add a default `SuiteEventApplier::lock_owner` hook before ingest locks a link.
- Return 422 `suite_payload_invalid` for typed payload rejections. Export the field validators and keep existing applier signatures.
- Accept empty boolean settings as false.
- Cover HTTP error codes, rate-limit keys, delivery revocation, link isolation, failed exchanges, replay, URLs and wire contracts in protocol tests.
- Use real catalog types in the event-id vectors. Products that copy the vectors should refresh them.

## [0.10.2] - 2026-10-08

## [0.10.1] - 2026-10-08

- Keep the default build free of database, Tokio and HTTP dependencies. Gate SQLx ports and stores behind `postgres`, services behind `runtime`, and the guarded peer client behind `delivery`.
- Check each feature build with Clippy and test a domain consumer without features.

## [0.10.0] - 2026-10-08

- Look up metadata for the own app and inactive peers by id. Share peer validation vectors with the client.
- Document how existing suite migrations and pending release packages adopt the crate.
- Add product-neutral peer linking, PKCE, sealed per-link secrets and catalog-driven payload validation.
- Add transactional outbox and inbox stores, signed delivery and revocation, rate limits, circuit accounting, replay, HTTP routes, job handling and hourly cleanup.
- Send bounded peer revokes before account erasure, then delete suite rows in the product transaction.
- Lock the product owner before suite cleanup so concurrent domain writes cannot leave delivery jobs behind.
- Serialize replay, connection-test and disconnect jobs with erasure before locking links.
- Add a domain transaction owner lock and reject unfenced enqueues during erasure without aborting the product transaction.
- Validate shared protocol fixtures and payload vectors against unit tests and PostgreSQL router tests.
