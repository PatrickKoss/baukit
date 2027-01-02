# Changelog

All notable changes to `baukit-auth` are documented here.

## [Unreleased]

## [0.56.0] - 2027-01-02

## [0.55.0] - 2026-12-31

### Added

- `erase_profile_browser_sessions` and migration `0011_baukit_auth_erased_sessions.sql` (`POSTGRES_ERASED_SESSIONS_MIGRATION_SQL`). A session refresh after a profile erasure answers 401 `profile_erased`.

## [0.54.0] - 2026-12-31

### Breaking

- `ApiToken`, `ClientGrant`, `NewApiToken` and `ClientGrantChange` have the fields `write_limit_per_day`, `spend_limit_per_day`, `ask_first` and `resources`.
- `RecheckError` has the new variants `LimitReached`, `OperationReused`, `SelectionUnsupported` and `OutsideSelection`.
- Permissions can be `.askable()` and routes can use `Access::AsksFirst`. A request without approval answers 403 `must_ask_first`. `PostgresPendingActionStore` runs approved actions through an `ActionRunner`, whose `record_rejection_in` is required and whose `touched` defaults to empty. `approve`, `reject` and `list_for_owner` take the deciding `Caller`, and `ActionRun` gained `Refused` and no longer implements `Copy`, `Clone` or `Eq`.
- `ClientGrantStore::change` uses a dedicated error type, and `Access::Selected` applies chosen objects on a route.
- `recheck_approved_send`, `repeat_approved_send` and `recheck_started_job` take a `touched` slice of object ids.

### Added

- Daily write and spend limits for API tokens and OAuth client grants: `credential_usage`, `GrantLimitReached`, `Caller::reserve_spend`, `reserve_spend`, `return_spend`, `erase_owner_credential_usage`, `purge_credential_usage`, `erase_owner_spend_holds`, `purge_spend_holds` and migration `0008_baukit_auth_credential_limits.sql`.
- Pending actions for askable permissions: `ask_first`, `pending_action`, `export_for_owner`, `about`, `from_stored_api_token`, `OwnTokenTable`, `claim_approved_send`, `recheck_approved_send`, `record_refused_send`, `repeat_approved_send`, `erase_owner_pending_actions` and migration `0009_baukit_auth_pending_actions.sql`. A rejected question answers 409 `action_rejected` for 24 hours, and a newer question about the same object cancels the older one.
- Chosen objects for API tokens and OAuth client grants: `chosen_objects`, `Permission::within`, `ChosenObjects`, `Selection::as_sql`, `Caller::recheck_objects`, `recheck_credential_objects`, `Touches` and migration `0010_baukit_auth_chosen_objects.sql`. `resources` holds up to 100 ids per type, and a missing list means all objects.
- `POST /auth/session/return` stores a page with a one-time code in an encrypted `HttpOnly` cookie for 30 minutes during sign-in. Exchanging with the same `returnKey` returns `returnRoute` and clears the cookie, and logout clears it too.
- `Principal::with_subject` gives a verified principal another subject while keeping its credential.
- `Caller::needed`, `Caller::with_needed`, `AccessTable::rule` and `client_grant::recheck_started_job` store and recheck the exact permissions that started a job.

### Changed

- `check_client_grant` answers 401 `unauthenticated` with the `invalid_token` challenge when an OAuth client's account does not exist or was erased. Before, it answered 403 `permission_denied`.

## [0.53.0] - 2026-12-29

### Added

- The module `access` has permissions, the `Caller`, the `AccessTable` of all routes and the `enforce_access` layer. A route without a rule answers 403, and an API operation without one stops the start.
- `OidcConfig::with_first_party_clients` names the product's own apps, whose tokens are the user's session. `Principal` has `is_session`, `with_session` and `with_scopes`.
- `Permission::on_by_default` marks a read that is harmless for every user. `AccessTable::new` refuses the mark on any other action with `AccessTableError::OnByDefault`.
- `AccessTable::rules` lists the rules.
- `access::document_access` writes the rule of each route into the OpenAPI document, as `x-access` and as the scopes of the bearer scheme.
- `access::permissions_schema` returns the content of a `permissions.json` that a product commits and compares in a test. `AccessTable::permissions` lists the permissions of the rules, and `Action::as_str` returns the text of an action.
- `client_grant::ClientGrantService` stores a grant for each OAuth client that an account connected. It reads the grant on every request, so a revoke refuses the next one. `PostgresClientGrantStore` needs the new migration `0007_baukit_auth_client_grants.sql`.
- `Principal::with_client` names the issuer and the OAuth client of a principal that a trusted adapter creates.
- `PostgresClientGrantStore::with_audit_events` records each change of a client grant in its transaction. `with_audit_account` maps the owner to the account.
- `PostgresApiTokenStore::with_audit_events` records each created and revoked token in the transaction of the change. `with_audit_account` maps the owner to the account.
- `ApiTokenService::record_created_in` records the creation of a token in the transaction that inserts it.
- `Caller::via` returns `Via::OauthClient` for a caller that `ClientGrantService::caller` read.
- `client_grant::GrantCheck` and the layer `check_client_grant` apply the stored grant of an OAuth client before `enforce_access`. A permission that the grant lacks answers 403 `grant_required` with the address of the settings page.
- `Caller::recheck` and `client_grant::recheck_credential` read the grant or the API token again inside a write transaction, so a request or a job that waited cannot write after the revoke.
- `Caller::recheck_own_token` and `client_grant::recheck_own_token` do the same for API tokens in the product's own table. The product reads the row and passes it as `OwnTokenRow`.
- `ApiTokenVerifier` takes a service with `with_audit_account`, `with_audit_events` or `with_clock`. The principal gets the subject that the `ApiTokenAuditAccount` resolves, so a product whose owner ids are internal user ids no longer writes its own verifier.
- `Caller::with_token_permissions` limits a caller to the permissions of its token.
- `ClientGrantService::with_own_clients` names clients that the product ships, such as a browser extension with the device flow or a hub, and the permissions their grant starts with. Each call has its own list.

### Changed

- **Breaking:** `PostgresApiTokenStore` and `PostgresClientGrantStore` have type parameters for the audit events and the account. The defaults record nothing.
- The audit entry of a new API token has its permissions.
- **Breaking:** `NewApiToken::new` takes the permissions and the expiry. A token needs 1 to 64 permissions of the form `<resource>:<action>` and expires within 365 days (`MAX_API_TOKEN_LIFETIME`). `expires_at` of `NewApiToken` and `ApiTokenRecord` is a `Timestamp`.
- **Breaking:** a second call of `Caller::with_user_permissions` can only narrow the first limit. Before, it replaced it.
- **Breaking:** `ApiTokenStore::list_for_owner` and `ClientGrantStore::list_for_owner` take the time. They return at most 200 rows (`MAX_LISTED_API_TOKENS`, `MAX_LISTED_CLIENT_GRANTS`), active ones first, then newest first. Before, the list had no bound and no order by state.
- Recording the last use of an API token skips a row that a transaction holds, so it no longer waits for one. Of several requests at the same moment, the stored use can be an earlier one.
- **Breaking:** `ApiTokenStoreError::Internal` holds the error of the adapter as `Arc<dyn Error + Send + Sync>` and returns it from `source()`. Before, it held a `String`. `ApiTokenStoreError::internal` takes an error, a `String` or a `&str`, no longer any type with `Display`. The enum no longer has `PartialEq` and `Eq`, so compare with `matches!`.
- `API token store verification failed` has the field `cause` with the SQLSTATE, table and constraint of a database error.
- The router of the browser session writes one ERROR line for a store or an audit log that is down, `request answered as unavailable` with the cause. Before, it wrote two lines.
- `client_grant::ClientGrantStoreError` and `GrantOwnerError` keep the error of the adapter and return it from `source()`. `new` takes an error, a `String` or a `&str`. They no longer implement `PartialEq` and `Eq`.
- `GrantDenial::Unavailable` holds a `GrantReadError` with the cause. The response of a denial writes the log line, so code that answers without this response has to log the cause itself.
- A client grant or an API token that cannot be read writes one ERROR line, `request answered as unavailable` with the cause.

### Removed

- **Breaking:** `NewApiToken::with_grants`, `NewApiToken::expiring_at` and `MAX_API_TOKEN_GRANT_LENGTH`.

### Fixed

- A sign-in whose audit event cannot be written answers `503 audit_unavailable` with `Retry-After: 5`. The header was missing.
- The log lines of client grants, credential rechecks and browser sessions show the SQLSTATE, table and constraint of a database error instead of its message, which can hold values of a row.
- A login trace that fails outside the database keeps its cause.
- `GrantCheck` answers as for an unknown account when an erasure removes the account while the grant is read or created: 403 `permission_denied` on REST, 401 on MCP. Before, both answered 503. It asks `GrantOwner::owner_of` a second time when the grant store fails.

## [0.52.0] - 2026-12-25

### Added

- `tests/adapter_vs_fake.rs` holds `InMemoryApiTokenStore` equal to `PostgresApiTokenStore` with an active token limit on generated command streams.

### Changed

- **Breaking:** `ClerkOAuthVerifier::new` and `ClerkOAuthVerifier::from_jwks_uri` take a list of client IDs instead of one. Pass `["client_a"]` for a single client. A token of any listed client passes. An empty list and a blank entry fail at construction.
- A list of authorized parties, audiences, allowed clients or required scopes with an entry of only spaces fails at construction. Before, only an empty entry did.
- The clients for the identity provider name its host in telemetry: the token verifier the hosts of the discovery document and of the JWKS, the browser session its provider.

### Fixed

- A refused `POST /auth/session/refresh` answers `401` without a `Set-Cookie`. Before, it deleted the cookie, and a late refusal of an old session could delete the cookie of a sign-in that finished in another tab meanwhile. `POST /auth/session/logout` still deletes the cookie.

## [0.51.4] - 2026-12-23

### Fixed

- `erase_subject_browser_sessions`, which "sign out everywhere" and data-subject erasure call, could leave a session alive when a refresh or login of the same subject ran at the same moment. Every session request now holds an advisory lock on its subject, and the erasure waits for these locks and deletes what the requests stored. It can take as long as one IdP request. A refresh that comes later answers `401`. During a rolling update an instance of an older release still races, so the fix holds once every instance runs this release.
- `erase_subject_browser_sessions` takes a `&PgPool`, a `&mut PgConnection` or a `&mut *transaction` (the sealed trait `SessionErasureTarget`) instead of any `PgExecutor`. A pooled connection is passed as `&mut *connection`, and a caller that is itself generic over `PgExecutor` changes its bound. In a caller's transaction the erasure runs without a savepoint. The transaction has to be `READ COMMITTED` and erases one subject.
- Two requests with an older and the newest cookie of one session could deadlock in PostgreSQL and answer `503`.
- Sign-ins and sign-outs that wait for a refresh of the same session or for an erasure could take every connection of the pool. At most a quarter of the pool waits now, and the rest answer `503 unavailable` with `Retry-After: 1` after a second.
- A sign-out that fails with `5xx` keeps the session cookie. Before, it cleared the cookie while the session lived on, and a second try answered `204`. A sign-out whose stored ID token cannot be decrypted returns the end-session URL without the hint instead of `500`.
- `purge_browser_sessions` steps over a family with a locked row instead of waiting for it. Such a family does not count towards the limit, so it neither ends the run of the maintenance job early nor makes its batches small.
- A browser session survives a refresh while the IdP's key set answers with an error status or an invalid document. The refresh keeps the previous ID token.
- A client that disconnects no longer cancels the JWKS fetch that other requests wait for. Every request that waits for one fetch gets the same answer, and a fetch that takes too long no longer holds them.
- At most 256 lookups per key cache wait for a key fetch, for at most the request timeout plus 5 seconds (`OidcVerifier`) or 15 seconds (`KeySetCache`). The others get an unavailable error, so a provider that hangs cannot use up the server's concurrency. Tokens with a known key keep working.
- A failed JWKS fetch gives every request that needed it the same error, also during the cooldown. An unknown key ID gets that failure instead of `UnknownKeyId`.
- A login or refresh whose session insert is abandoned halfway leaves the transaction open. Before, sqlx ended it, and later writes on the same transaction were stored one by one. No caller in this crate reuses a transaction after that.
- A database error while a refresh stores the new refresh token no longer signs the user out when another tab refreshes at the same moment. The refresh reserves the session in the database before it calls the IdP, and other refreshes of that session wait for it. After a second they answer `503 unavailable` with `Retry-After: 1` and keep the cookie.
- A refresh that cannot store the new token answers `503` and tries again in the background for up to 5 minutes, so a session survives a short database outage. The browser gets its answer after at most 7.5 seconds of attempts. An attempt that hangs for 30 seconds gives up its connection, and at most two connections per turn wait for the database like that. A session that a sign-out, a sign-in or an erasure ends meanwhile stays ended. The new token is revoked at the IdP unless the user signed in again, because single sign-on can give the new session the same IdP session.
- At most 256 refreshes per process try again in the background. They use at most a fifth of the pool, and the README lists how the pool is shared. In a pool of 3 or 4 connections, or with a high `with_max_concurrent_refreshes`, sign-ins and sign-outs that wait for a lock now take the turns of refreshes. In a pool of 8 or 10 connections one of them waits at a time instead of two. An error like SQLSTATE 42P05 that a connection pooler causes counts as one that passes, and an error that another attempt cannot help ends the attempts.
- While tokens wait, the process answers other requests that ask whether it is alive, on one connection that it keeps in a pool of 5 or more and borrows in a smaller one. It waits at most a second for a borrowed connection and a second for the answer on it. It works with up to 450 milliseconds per round trip to the database. A request sends the old refresh token only after an owner stayed silent for 10 seconds in which the database answered, so an outage or two of any length do not end a session. When a process dies during a refresh, the session answers `503` to seven more requests.
- Connections that the network drops inside a session transaction, or while they wait for the session's lock, no longer block the session until PostgreSQL notices. They block it for at most 30 seconds, or for the IdP's request timeout plus 8 seconds when that timeout is above 22 seconds. Each transaction of the session store sets its own `idle_in_transaction_session_timeout` of 10 seconds, or the IdP's request timeout plus 5 seconds while a refresh calls the IdP, and a `lock_timeout` of 20 seconds. They replace the pool's values until the transaction ends. With the default `lock_timeout` of a generated pool, a request that waits for a lock now waits up to 20 seconds instead of 5. After that it answers `503`, and an erasure on a pool fails with SQLSTATE 55P03 and deletes nothing. Transactions that a product passes in keep their settings.
- A request or an erasure on a pool whose connection the network dropped no longer waits without a limit. sqlx sets no TCP keepalive, so that wait could last until the process restarted. It fails when a statement has no answer after 25 seconds, a request with `503`. The limit counts per statement, so a request that also waited for a lock can pass the `request_timeout` of the HTTP layer, 30 seconds by default, and then answers `504 request_timeout`. A rollback that has no answer after 5 seconds closes the connection, which frees its place in the pool.
- A sign-out reads the data keys before it opens its transaction. With an empty key cache and a full pool it held its connection while it waited for another one. A read of the keys that takes longer than 10 seconds fails, or 3 seconds while a transaction is open.
- A sign-in whose browser still has the cookie of a previous session fails with `503` when it cannot read that session because of a database error. Before, it could sign in and leave the previous session alive.
- A batch of `purges(pool)` fails when the database does not answer for 5 minutes, and its connection closes. Before, a connection that the network dropped could stop the maintenance run until the process restarted.
- A commit that went through although the database reported an error no longer ends the session.
- Two refreshes with the same cookie at the same moment no longer end the session when one of them is held up in the backend, for example because it waits for a connection of a full pool, and the browser uses the new cookie meanwhile. An old cookie ends the session only when its request arrived after a newer cookie was used. A request that arrived earlier answers `503` with `Retry-After`, gets no token, and the next request with that cookie ends the session. A request that is held up in the network before it reaches the backend still counts from its arrival.
- Each refresh makes one more commit. No migration is needed. Instances of older releases ignore the reservation, so the fix holds once every instance runs this release.

### Changed

- `KeySetCache` needs a Tokio runtime with time enabled, or the first fetch panics. `#[tokio::main]` and `enable_all()` enable it.
- An outage of the key set logs one error line per key fetch, or per minute and cause. The single request logs at debug. Alert on the rate of `5xx` answers instead of the number of these lines.
- The JWKS cooldown and the age of a key set count from the end of the fetch, not from its start. A failed fetch logs one warning, "JWKS fetch failed", which replaces "JWKS refresh failed; serving the stale key set".
- `auth_key_cache_requests_total` counts each fetch once as `fetched` or `failed`, however many lookups waited for it.

### Added

- `BrowserSessionState::pending_rotations()` returns a `PendingRotations`, and its `stored()` waits until every refreshed token is stored. Await it on shutdown, at the same time as the background tasks and before the pool closes, or a deployment during a database outage signs users out. Without it nothing else changes. Generated products do this: `ComposedApi` has the field `pending_rotations`, and `end_background_work` waits within the drain budget.
- `VerificationFailureLog`, the limiter of these lines, for services that call a verifier themselves.

## [0.51.3] - 2026-12-20

## [0.51.2] - 2026-12-20

## [0.51.1] - 2026-12-19

## [0.51.0] - 2026-12-18

- Startup identity-provider discovery retries that fail within the first 2 s (`STARTUP_GRACE`) log at DEBUG instead of WARN; later ones stay WARN. A success after retries logs one INFO line "connected after retries" with the fields `attempts` and `elapsed_s`.

## [0.50.0] - 2026-12-17

## [0.49.3] - 2026-12-17

## [0.49.2] - 2026-12-16

## [0.49.1] - 2026-12-16

## [0.49.0] - 2026-12-15

## [0.48.0] - 2026-12-14

- Fix: the 401 `session_expired` of the browser session routes sends `WWW-Authenticate: Bearer`, as every other 401 does.

## [0.47.1] - 2026-12-14

- The browser-session routes answer `503 unavailable` with `Retry-After: 5` instead of `500 internal` when PostgreSQL cannot serve them. The cookie and the session stay.

## [0.47.0] - 2026-12-14

### Security

- `ClerkVerifier` refuses every token with a `client_id` claim with `WrongTokenType`, with or without `azp`. Before, a Clerk OAuth access token without `azp` counted as a full session when `allow_missing_authorized_party()` was set, whatever its `scope`. A product that sends OAuth access tokens to its API verifies them with `ClerkOAuthVerifier` or `ClerkMcpVerifier`. A product whose Clerk session token template adds a `client_id` claim must rename that claim.
- `ClerkVerifier` also refuses a token with the header `typ: at+jwt` or `application/at+jwt`, which Clerk documents for OAuth access tokens, and a machine-to-machine token, whose subject starts with `mch_`. Both answer `WrongTokenType`. Before, a machine token without `azp` counted as a user session when `allow_missing_authorized_party()` was set.
- Breaking: `ClerkVerifier` and `WorkOsVerifier` refuse a token that carries an `aud` claim with `WrongAudience` unless `with_audiences` names one of its audiences. Default session tokens have no `aud` and keep working. Before, a token from a JWT template made for another service passed as a session. If your Clerk or WorkOS token template writes `aud`, call `with_audiences` at the bump. See `docs/migrations/session-token-audience.md`.

### Changed

- The `503` for an unavailable identity verification has `x-baukit-unavailable-scope: service`, because it stops every signed-in route. The answers of the browser-session routes do not.
- Behavior change: at most half of the pool's `max_connections` browser-session refreshes run at the same time in each process, because a refresh holds a connection while it waits for the IdP. Before, a slow IdP could take every connection. A refresh that gets no turn within a second answers `503 unavailable` with `Retry-After: 1` and keeps the session. Set another limit below `max_connections` with `BrowserSessionConfig::with_max_concurrent_refreshes`.
- `OidcConfig::requiring_access_token_type()` compares the `application/` prefix of `typ` without case, like the rest of it.
- Behavior change: a logout with a replaced session cookie revokes the whole session and its refresh token at the IdP. It still answers `204` and clears the cookie. Before, it ended nothing once a newer cookie was used or 5 minutes had passed, so a user whose session was taken over could not end it. A refresh with the same old cookie already ended the session.
- Fix: a refresh keeps the session while the new ID token cannot be verified, because the key set is unreachable or does not list the signing key yet. It stores the new refresh token, keeps the previous ID token for the end-session URL and logs a warning. Before, the new refresh token got lost and the next refresh ended the session. An ID token with a bad signature or another subject still fails.
- Fix: when the IdP refuses the refresh token while an old cookie recovers a lost response, the backend revokes the session, clears the cookie and answers `401 session_expired`, as any other refused refresh does. Before, it answered `400` and kept the dead session.
- Fix: an access token served to an old cookie reports an expiry of at most 5 minutes after the cookie was replaced. Before, a browser that missed the new cookie and got a longer access token refreshed too late and was signed out.
- Fix: `purge_inactive_api_tokens` deletes at most `limit` tokens. PostgreSQL could run the limited `SELECT` inside `IN (...)` once per row, and one batch then deleted every inactive token.

## [0.46.0] - 2026-12-14

- Fix: lost refresh responses in a row no longer end the session. Until a newer cookie is used, the old one keeps working for 5 minutes after it was replaced. Before, the second recovery revoked the family as reuse. A copied old cookie can refresh for as long, where its second use more than 10 seconds later used to revoke the family.
- A logout with an old cookie ends the session under the same rule, also after several lost responses.
- Fix: a recovered cookie that reaches the browser late still works, unless a newer cookie was used.
- Fix: the browser session revokes refresh tokens through the internal issuer URL when the IdP's `revocation_endpoint` lies under the public issuer. Before, the call went to the public address, which egress rules may refuse. An endpoint on another host and the `end_session_endpoint` stay as discovered.
- The backend logs the family when an older cookie gets the newest access token inside the 10 second window, like it does for a new cookie after it.
- The log line of a failed refresh token revocation names the cause. Before, it said only that the IdP is unavailable.
- Fix: a logout ends the session when the response of the last refresh got lost. Before, a logout more than 10 seconds after that refresh answered `204` and left the session and its IdP token valid until the idle expiry. It works for 5 minutes after the refresh, like the recovery of a lost refresh.
- `SessionTrace` writes `Logout` and `SignIn` lines, and `models/BffSessionFamily` checks logout, a second sign-in and the purge.
- `purges` lists the purges of `api_tokens` and, with `browser-session`, of `baukit_auth_browser_sessions` for the maintenance run.
- Fix: failed OIDC discovery no longer blocks the next call. The browser session exchanges tokens over its own client with its own circuit breaker, and so does the verifier when it fetches the signing keys. Before, discovery that failed several times and then succeeded opened the shared breaker, and sign-in answered 503 for about 30 seconds.
- A rate-limited browser session request rounds `Retry-After` up to whole seconds. Before, it rounded down, so a client came back too early.

## [0.45.0] - 2026-12-13

- Breaking: managed data keys seal the browser sessions. `BrowserSessionConfig::new` loses its `cipher`, `BrowserSessionState::discover` takes the `ManagedKeys` of the session ring, and `BrowserSessionRows` seals the rows again during a rotation. Three new reference migrations add the ring, the foreign key to the data key and its index. Sessions from before end. See `docs/migrations/managed-data-keys.md`.
- A rotated or revoked session drops its tokens. Before, the row kept them until the purge.
- Breaking: `BrowserSessionConfig::with_client_auth(ClientAuth)` replaces `with_client_secret`. `with_client_secret` sent HTTP Basic, which is `client_secret_basic`. Discovery fails with the new `IdpDiscoveryError::ClientAuth` when the IdP does not list the method. `browser-session` enables `client-auth`. See `docs/migrations/oauth-client-auth.md`.
- Breaking: `IdpError::ClientRefused` is new. A token endpoint that answers `invalid_client`, `unauthorized_client`, `unsupported_grant_type` or 401 no longer counts as a refused grant, so a wrong client secret answers 503 and keeps the sessions. Before, a refresh with it ended the session.
- The `client-auth` feature adds `client_auth::ClientAuth`, the configured OAuth client authentication method (`none`, `client_secret_basic`, `client_secret_post` or `client_assertion_file`), and `client_auth::OAuthClient`, which sends authenticated form requests through a `GuardedClient`. It uses the current value of a `LiveSecret`, reads an assertion file for each request, refuses an expired assertion, and repeats a request once when the server refused a secret that has changed since. `invalid_client` is a refusal, and so is 401 with `unauthorized_client`, which Keycloak sends for a wrong secret.
- An API token name with a NUL character is `ApiTokenError::InvalidName`. Before, the database refused it and the caller got `ApiTokenError::Storage`.
- `BrowserSessionConfigError::CredentialsDisabled` says that the `HttpOptions` given to `discover` miss `allow_credentials`.

## [0.44.0] - 2026-12-12

## [0.43.2] - 2026-12-12

## [0.43.1] - 2026-12-12

## [0.43.0] - 2026-12-11

- Breaking: the browser session and key set cache use the `baukit-core` `Clock`. `ApiTokenService` gains a clock type parameter and `with_clock`. See `docs/migrations/clock-and-rng-ports.md`.
- Tests: a model-based test drives refreshes, lost refreshes and waits against the PostgreSQL session store and writes BffSessionFamily traces.

## [0.42.0] - 2026-12-11

- `baukit-trace` is a required dependency without default features. The browser session emits `BffSessionFamily` protocol span events for each refresh step (begin, IdP refresh, grace replay, grace lapse, head recovery, store commit) and an `ErasureSaga` `Login` on sign-in, in every build. Fields are outcome flags only, never session or family ids.
### Changed

- OIDC discovery retries log `discovery_url` (without user info, query or fragment) and the error's
  full source chain instead of only "OIDC discovery failed".
- Breaking: `VerificationError::DiscoveryBudgetExhausted` and
  `IdpDiscoveryError::BudgetExhausted` are struct variants `{ discovery_url, last }`, and their
  `Display` names the discovery URL. Match `{ last, .. }` where you matched the tuple field.

## [0.41.1] - 2026-12-08

## [0.41.0] - 2026-12-07

## [0.40.0] - 2026-12-06

## [0.39.0] - 2026-12-05

## [0.38.0] - 2026-12-04

## [0.37.0] - 2026-12-03

- `SessionTrace::with_subject_logins(process, pool)` makes the session exchange log the ErasureSaga `Login` into `baukit_trace_events` after the session commits, tagged with the subject. The `trace-validation` feature now also enables `baukit-trace/postgres`. Without the feature it does nothing.

- Add `SessionTrace` and `BrowserSessionState::with_trace`. With the `trace-validation` feature the refresh service writes `models/BffSessionFamily` trace lines tagged with the family id; without it `SessionTrace` is zero-sized and does nothing. `BrowserSessionError::SharedState` is returned when `with_trace` runs on a state that was already cloned. The `trace-validation` feature now pulls `baukit-trace` as an optional dependency, and the trace test driver uses the same line mapping as the service. Refreshes in flight at once log tabs t1 to t3, the lowest free one first, and a fourth logs `overflow`, which the trace spec rejects. `rotate_unused_head` logs `RecoverHead` and a passed grace window logs `GraceLapse`, both now model actions in `BffSessionFamily.tla`.

- `ApiTokenService<S, A = NoAuditEvents>` and `BrowserSessionState<L, S, P, C, A = NoAuditEvents>` take a `baukit_audit::AuditEvents` through `with_audit_events`. Issuing and revoking a token record `api_token_created` and `api_token_revoked` after the store write, named by the authentication subject so erasure unlinks them. The subject is the owner id by default (`OwnerIdIsSubject`, as `ApiTokenVerifier` assumes); products whose owner ids are internal user ids set an `ApiTokenAuditAccount` with `with_audit_account`; the session exchange records `login` after the session commits and answers 503 `audit_unavailable` without a cookie when the write fails. baukit-auth has no role-change code, so `role_changed` stays with the product.

## [0.36.1] - 2026-12-02

## [0.36.0] - 2026-12-01

- Zero registration uses `increment(0)` and runs on every construction, with no process-wide guard. A test recorder installed after the first construction now sees the zero series too.

- Add `auth_decisions_total{outcome,reason}`, an `authenticate` span with `enduser.authenticated` and `auth.decision`, an `info` denial line with the reason code, and `AuthRejection::reason`. Every `AuthState` registers every decision at zero. Breaking: `AuthState::from_shared` is no longer `const`.

## [0.35.1] - 2026-12-01

## [0.35.0] - 2026-12-01

## [0.34.1] - 2026-11-29

## [0.34.0] - 2026-11-29

- Breaking: `IdentityVerifier`, `ApiTokenStore`, `KeySource`, `SessionStore` and `BrowserSessionRateLimiter` return `impl Future + Send`, and their future aliases are removed. A config-selected provider is the new `ProviderVerifier` enum, and a mixed list holds `Box<dyn DynIdentityVerifier>`. `AuthState<V>`, `ApiTokenService<S>`, `ApiTokenVerifier<S, F>`, `KeySetCache<S, C = SystemClock>` and `BrowserSessionState<L, S, P, C>` take their ports as type parameters. The `Principal` extractor reads state through the new `HasAuthState` trait instead of `FromRef<S> for AuthState`. See `docs/migrations/generic-ports.md`.

## [0.33.0] - 2026-11-28

## [0.32.0] - 2026-11-27

- Browser-session `idp_unavailable` (503) now sends `Retry-After`: the open circuit's or full bulkhead's delay, otherwise 5 s.
- `OidcVerifier::discover` and `BrowserSessionState::discover` retry transient discovery failures with jittered backoff within a startup budget (60 s, `OidcConfig::with_startup_budget`, `BrowserSessionConfig::with_startup_budget`) through `baukit_resilience::startup::retry_within`. After the budget they fail with the new `VerificationError::DiscoveryBudgetExhausted` or `IdpDiscoveryError::BudgetExhausted`. Issuer mismatches and invalid documents still fail at once.
- `OidcConfig::with_jwks_uri` sets the JWKS URL and skips discovery, so the verifier starts without the issuer. Invalid URLs fail with the new `OidcConfigError::InvalidJwksUri`.
- The default JWKS stale grace (`DEFAULT_JWKS_STALE_GRACE`) goes from 10 min to 1 h, so verification survives a longer IdP outage with the last good key set. Set `with_jwks_stale_grace` to keep 10 min.
- `OidcConfig::with_jwks_stale_window` sets the stale grace from 0.31.0 and rejects zero.
- New public `key_set_cache` module: `KeySetCache<S>` behind a `KeySource` port, with `KeySet`, `KeySourceFuture` and `KeyLookupError`, for any signing-key source.
- New metric `auth_key_cache_requests_total{source,result}` from `KeySetCache`. The OIDC verifier keeps the 0.31.0 JWKS cache and counts its lookups under `source="oidc"`.
- Breaking: `RateLimitOutcome` gains `Unavailable { retry_after }`. A browser-session rate limit that fails closed answers `503` with `Retry-After` instead of `429`.
- Outbound clients use the destination names `oidc` and `idp`. An open `idp` circuit maps to `idp_unavailable` (503) and keeps the session.

## [0.31.0] - 2026-11-26

- Breaking (schema): browser sessions seal their tokens as one credential-vault v2 record and store `record_id`. Apply `migrations/0003_baukit_auth_browser_session_record_ids.sql` (`POSTGRES_BROWSER_SESSION_RECORD_IDS_MIGRATION_SQL`) before deploying. Rows without a record id still open through v1. See docs/migrations/boundary-hardening.md.
- Access tokens keep audience as the trust boundary (RFC 9068). Without `with_allowed_clients`, any string `azp` passes, as before; multi-audience tokens still need one. Generated products set that list to their own client IDs in `config/local.toml`.
- Breaking: an access token that carries `nonce` fails with the new `VerificationError::WrongTokenType`. ID tokens still verify through `verify_id_token`.
- `OidcConfig::requiring_access_token_type()` makes the verifier accept only `typ: at+jwt` on the access path.
- JWKS refetches share one cooldown across all unknown key IDs (`with_jwks_refresh_cooldown`, default 30 s). A failed refetch serves the previous set for `with_jwks_stale_grace` (default 10 min). Keys that fail to parse are skipped instead of failing the whole set.
- The BFF session response adds `expiresIn` in seconds. Clients should compute expiry from their own receipt time.
- BFF refresh finishes and stores the rotated token even when the client drops the request. A lost refresh response no longer revokes the family. The previous cookie re-rotates until the new head is first used, for up to 5 minutes.
- Signing in again revokes the previous cookie's family. Logging out with an older rotated cookie no longer ends the live family.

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

- BREAKING: chrono is replaced by jiff 1.0. `ApiToken`, `ApiTokenRecord` and `NewApiToken` timestamps (`created_at`, `expires_at`, `last_used_at`, `revoked_at`), `ApiToken::is_active_at`, `NewApiToken::expiring_at`, `Principal::with_authenticated_at` and `authenticated_at`, and the browser-session store and service `now` arguments use `jiff::Timestamp`. See the type mapping in `cli/CHANGELOG.md`.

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

### Added

- `BrowserSessionConfig::with_internal_issuer(url)` sets the realm URL the backend uses for discovery and IdP calls when the public issuer is only reachable from browsers, as with a backend in a container next to Keycloak. The egress policy allows only that origin, and the discovery document must still name the public issuer.

## [0.19.2] - 2026-11-08

### Added

- `BrowserSessionConfig::with_rate_limits(BrowserSessionRateLimits)` sets the per-IP and per-session buckets. Defaults stay at `AUTH_SESSION_IP_LIMIT` (30/min, burst 10) and `AUTH_SESSION_ID_LIMIT` (12/min, burst 4). Group names stay fixed. A zero `requests_per_minute` fails with the new `BrowserSessionConfigError::ZeroRateLimit`. Intended for end-to-end stacks that sign in many times from one address.

### Fixed

- `BrowserSessionConfig` stores redirect and post-logout URIs in their WHATWG serialization, and the code exchange compares the serialized `redirectUri`. `http://localhost:5573` now matches the `http://localhost:5573/` that `@baukit/auth-web` sends. A URI that does not parse fails `validate` with `InvalidRedirectUri`.

## [0.19.1] - 2026-11-08

## [0.19.0] - 2026-11-07

- Breaking: `IssuedApiToken` no longer implements `PartialEq` or `Eq`, so the secret is never compared in variable time. Its `Debug` output redacts `secret`.
- Breaking: `ClerkVerifier` rejects session tokens without `azp` (`WrongAuthorizedParty`). Clerk omits `azp` when the request has no `Origin`, as native apps do; `ClerkVerifier::allow_missing_authorized_party()` accepts those tokens again. A present `azp` must still be in the allowlist.

### Changed

- `OidcVerifier` fetches discovery and JWKS documents through a `baukit-egress` `GuardedClient`. By default it reaches only the exact scheme, host and port of the issuer (or of the explicit JWKS URL). The JWKS URL named by discovery gets its own exact-endpoint allowance. `OidcConfig::with_egress_policy` overrides the policy. `baukit-egress` is no longer optional.
- Breaking: `VerificationError::Client` carries `EgressClientError`, `DiscoveryRequest` and `JwksRequest` carry `Box<EgressError>`, and `InvalidDiscoveryDocument` and `InvalidJwksDocument` carry `serde_json::Error`. New variants `EgressEndpoint` and `EgressOptions` report a configuration the guard cannot use. A request the guard refuses is misconfigured, not unavailable.

- New `browser-session` feature: `browser_session::router` serves `POST /auth/session/{exchange,refresh,logout}` (ADR 0006). The refresh token stays server side in `baukit_auth_browser_sessions` (sealed with `CredentialCipher`); the browser holds a `__Host-` HttpOnly SameSite=Strict cookie. CSRF needs `X-Baukit-Session: 1` and an allowed Origin. Refresh rotates under a row lock with a 10 s reuse grace; reuse after it revokes the family. The ID token is verified against the issuer JWKS. Rate limiting goes through the `BrowserSessionRateLimiter` port. Migration `0002_baukit_auth_browser_sessions.sql`.

## [0.18.3] - 2026-11-07

## [0.18.2] - 2026-11-06

## [0.18.1] - 2026-11-05

### Added

- `CLERK_SIGN_IN_TIME_CLAIM` (`session_created_at`). `ClerkVerifier` maps that custom session-token claim, Unix seconds, to `Principal::authenticated_at`, because Clerk session tokens carry no `auth_time`. It takes precedence over `auth_time`; without either, the principal has no authentication time, as before.

## [0.18.0] - 2026-11-05

## [0.17.1] - 2026-11-03

## [0.17.0] - 2026-11-02

## [0.16.0] - 2026-11-02

- Added `ClerkMcpVerifier` for Clerk OAuth access tokens from dynamically registered MCP clients. It checks signature, issuer, expiry, a non-empty `client_id` and a configured set of required scopes, and rejects Clerk session tokens. `VerificationError::MissingScope` is new.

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

- Clarify that `Principal::from_api_token` requires a token verified against the
  current store on every request. API-token grants stay separate from OIDC scopes;
  MCP uses the grants as its effective scopes.

## [0.11.0] - 2026-10-22

- Breaking: `VerificationError` and `AuthRejection` are now non-exhaustive.
  Both add `Unavailable`; `AuthRejection` also adds `Misconfigured`. Downstream
  matches need a wildcard arm. Store failures, OIDC connection and body-read
  failures, timeouts, and provider 408, 429, or 5xx responses return HTTP 503 with
  the standard `unavailable` envelope and `Retry-After: 5`. Fully received but
  invalid provider metadata or JWKS documents, other provider 4xx responses, and
  server configuration errors return HTTP 500 without `Retry-After`. Neither
  response sends an OAuth challenge. Invalid, revoked, unknown, and expired
  credentials still return 401.
- Add `VerificationError::is_unavailable()` and `is_misconfigured()`, plus a pure
  `From<VerificationError>` conversion for `AuthRejection`. Request handling logs
  infrastructure failures at error level with safe causes. Store errors log only
  their variant kind. HTTP error displays omit URLs and private diagnostics.
- Add `MAX_API_TOKEN_NAME_LENGTH`, `ApiTokenService::prepare` and `prepare_at`,
  and the `sqlx-postgres` helper `insert_api_token`. Preparation returns an opaque
  `PreparedApiToken` and the one-time `GeneratedApiToken`. The insert helper
  requires a prepared token, so callers cannot bypass validation with a raw
  `ApiTokenRecord`. Products can insert under their own lock in the same
  transaction as policy checks and other writes. The store validates records
  through the same prepared type and uses the same INSERT helper.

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

- `Principal::from_api_token(subject, token)` is public. Products whose token owner is not the
  OIDC subject build API-token principals with the resolved subject and keep the token's grants
  and `created_at` as `authenticated_at()`. `ApiTokenVerifier` still uses the owner id.
- Add `ApiTokenFormat::generate_secret()` for products that store tokens in their own tables.
  `GeneratedApiToken` exposes the secret, its `hash_api_token` hash, and display prefix.
  Debug output redacts the secret and hash, and drop zeroizes the secret unless
  `into_secret()` transfers it to the caller. `ApiTokenService` uses the same generation path.

## [0.10.23] - 2026-10-12

## [0.10.22] - 2026-10-12

## [0.10.21] - 2026-10-12

- API-token principals return the token's `created_at` from `authenticated_at()`. Before, they returned `None`, so after Retain re-onboarding every new token of the returning user stayed fenced. Tokens minted before the erasure stay fenced.

## [0.10.20] - 2026-10-12

## [0.10.19] - 2026-10-11

- Add `Principal::authenticated_at()` and `with_authenticated_at()` for verified login times. All token profiles validate numeric `auth_time` with the existing clock skew and reject malformed claims. API tokens and internal principals have no login time.
- Clerk session tokens have no `auth_time`. A Retain-erased user stays fenced until the product adds it through a Clerk JWT template. The claim must be this session's authentication time and stay unchanged on refresh. Never use user-level values such as `{{user.last_sign_in_at}}`: a sign-in on another device would advance the claim and admit an old pre-erasure session. Baukit does not map another Clerk claim automatically.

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

- Preserve exact issuer text in discovery and token checks, including bare hosts and trailing slashes.
- Add Clerk OAuth JWT verification bound to a dedicated OAuth client ID.

## [0.8.0] - 2026-10-07

## [0.7.4] - 2026-10-06

## [0.7.3] - 2026-10-05

- Use aws-lc-rs for cryptographic operations instead of a second ring dependency. Keep the supported algorithms and wire formats.

## [0.7.2] - 2026-10-04

## [0.7.1] - 2026-10-04

## [0.7.0] - 2026-10-04

### Added

- Add `OidcVerifier::verify_id_token(token, expected_nonce)` to require the
  login request's nonce on an ID token. Missing, malformed, and mismatched
  nonces return `VerificationError::WrongNonce`.
- Add `constant_time_eq` for secret bytes, using `subtle` 2.6.1. Unequal lengths
  return false; equal-length inputs do not stop at a differing byte. API token
  digest verification now uses this helper instead of a handwritten loop.

### Changed

- Use caret requirements for third-party Rust dependencies so products can take compatible
  updates. Keep Baukit crate versions exact.

- Generic OIDC access tokens with several audiences must carry a string `azp`.
  Client restrictions remain opt-in through `with_allowed_clients`, which
  requires `azp` from that list on every access token. Single-audience tokens
  keep their existing claim-mapping behavior without an allowlist.
- ID-token verification requires an explicit `with_client_id` and that client
  in `aud`. Several audiences require `azp` equal to the client, and any present
  `azp` must equal it. The API audience does not set the ID-token client. Clerk
  and WorkOS keep their access-token provider checks.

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

## [0.5.1] - 2026-09-29

## [0.5.0] - 2026-09-28

### Added

- Add the `sqlx-postgres` feature with `PostgresApiTokenStore`, an
  `ApiTokenStore` over the `api_tokens` table in
  `POSTGRES_API_TOKENS_MIGRATION_SQL`. The constant is available without the
  feature. Grants go into the same `INSERT` as the digest.
  `with_active_token_limit` counts and inserts under a per-owner advisory lock.
  `touch_last_used` never moves `last_used_at` backwards, and `revoke` matches
  the owner. Products copy the migration and add their own owner foreign key.
- Add `erase_owner_api_tokens` for owner erasure without a cascading foreign
  key, and `purge_inactive_api_tokens` for batched retention of revoked and
  expired tokens. Both need the `sqlx-postgres` feature.
- Add opaque API token grants. `NewApiToken::with_grants` sets them,
  `ApiTokenRecord::grants` and `ApiToken::grants` carry them, and
  `Principal::grants` returns them for API-token principals. Each grant is an
  RFC 6749 scope token of at most `MAX_API_TOKEN_GRANT_LENGTH` (128) bytes, and
  a token carries at most `MAX_API_TOKEN_GRANTS` (64). Anything else fails with
  the new `ApiTokenError::InvalidGrants`.
- Add `Principal::scopes`, read from the verified `scope` claim by default.
  `PrincipalClaimMapping::scope_claim` reads another claim. A space-delimited
  string and an array of strings both work.
- Add `PrincipalClaimMapping::profile_claims`, `Principal::profile_claims`,
  `Principal::profile_claim`, and `ProfileClaim` for caller-selected verified
  string and boolean claims such as `email` and `email_verified`.
- Add `ClerkVerifier::with_audiences` and `WorkOsVerifier::with_audiences` for
  products that need an `aud` check. Both adapters still skip the check by
  default. Add `with_profile_claims` and `issuer` to both, and
  `OidcVerifier::issuer`.
- Add `IssuerVerifier` and `MultiIssuerVerifier::from_verifiers`, so one
  multi-issuer verifier routes OIDC, Clerk, and WorkOS tokens.

### Changed

- Break: `ApiToken`, `ApiTokenRecord`, and `NewApiToken` gain a public
  `grants: BTreeSet<String>` field. Struct literals must set it. Store adapters
  must persist `ApiTokenRecord::grants` in the same write as the digest and
  return them on `ApiToken`.
- Break: `ApiTokenError` gains `InvalidGrants`. Exhaustive matches must handle
  it.
- Break: `PrincipalClaimMapping::new()` and `default()` now map `scope`, so
  OIDC, Clerk, and WorkOS verification reads it. A token whose `scope` is
  neither a string, an array of non-empty strings, nor null fails with
  `InvalidPrincipalContext`, where it used to verify.
- Break: `AuthRejection` challenges use the RFC 6750 `error_description`
  parameter instead of the nonstandard `hint`. Expired tokens now get
  `Bearer error="invalid_token", error_description="expired"` and every other
  rejected token gets `error_description="invalid"`. Clients that parsed
  `hint=` must read `error_description=`.
- Break: `ApiTokenPolicyRejection::with_detail` accepts camelCase detail names only, such as
  `activeCount`, because they become error `details` keys. A snake_case name such as
  `active_count` now returns `InvalidDetailName`. Codes stay snake_case.

## [0.4.0] - 2026-09-12

### Added

- Add `ClerkVerifier` and `WorkOsVerifier` provider adapters. Clerk verification
  checks an `azp` allowlist and maps the v2 `o.id` organization. WorkOS
  verification requires the configured Application `client_id` and maps
  `org_id`. Both accept provider session tokens without an `aud` claim and
  support explicit JWKS endpoints for tests, proxies, and WorkOS Emulate.
- Add optional `Principal::client_id()` and
  `PrincipalClaimMapping::client_id_claim()` for client-restricted product
  policies. The verifier maps only the configured claim after token checks.
  Missing client identity stays `None`; malformed mapped claims fail verification.

## [0.3.0] - 2026-09-04

### Added

- Add validated `ApiTokenPolicyRejection` codes with at most eight numeric
  details so adapters can return safe policy decisions.
- Add `establish_principal` for Axum compositions that need a verified
  `Principal` before rate limiting or other request middleware. Missing
  credentials continue without a principal; presented invalid credentials use
  the existing authentication envelope.

### Changed

- Change every `ApiTokenStore` operation from `String` failures to
  `ApiTokenStoreError`. Internal adapter diagnostics now map to the generic
  `ApiTokenError::Storage`; policy rejections map to
  `ApiTokenError::PolicyRejected`.

### Migration

- Update each product adapter to return `ApiTokenStoreError`. Wrap SQL and
  provider errors with `ApiTokenStoreError::internal`. Replace encoded policy
  strings with `ApiTokenPolicyRejection` and update API mappings to inspect its
  code and numeric details.
- Replace product-owned principal-caching middleware with
  `middleware::from_fn_with_state(auth, establish_principal)`. Protected route
  extractors remain unchanged and reuse the cached principal.

## [0.2.1] - 2026-09-03

## [0.2.0] - 2026-09-03

### Fixed

- Keep API token validation compatible with current stable Clippy's
  `nonminimal_bool` lint.

## [0.1.2] - 2026-09-01

## [0.1.1] - 2026-09-01

## [0.1.0] - 2026-08-25

### Added

- First public release of `baukit-auth`.
