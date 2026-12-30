# ADR 0006: The browser never holds a refresh token

## Status
Amended 2026-12-29.

## Context

`OidcClient` in `@baukit/auth-web` used to run authorization code with PKCE in the browser and write
access, refresh and ID tokens to `localStorage`. Any XSS bug or compromised npm dependency could read
the refresh token and keep the account for the token's lifetime. No crate, template or chart set a CSP.

Products are local-first PWAs whose local data must open offline without a token. Web and API run on
different origins of one site. Native apps keep tokens in secure storage, and MCP clients send bearer
tokens, so neither touches browser storage.

## Decision

The product backend is a narrow backend-for-frontend for token issuance only. API calls keep
`Authorization: Bearer`, so the verifier, MCP and native apps do not change.

- `baukit-auth` behind its `browser-session` feature has the `browser_session` module. Its router
  mounts under `BROWSER_SESSION_PATH_PREFIX`, `/auth/session`, with `POST return`, `exchange`,
  `refresh` and `logout`. The browser still receives the code on its own origin and posts the code and PKCE
  verifier to `exchange`. Session responses carry `accessToken`, `expiresAt` (epoch milliseconds),
  `expiresIn` (seconds) and `subject`. The client computes expiry from `expiresIn` when present, so a
  skewed server clock does not matter.
- The cookie is `__Host-<name>=<id>.<secret>; Path=/; Secure; HttpOnly; SameSite=Strict`, with
  `Max-Age` set to the idle timeout. Defaults are 30 days idle and 90 days absolute, capped by the
  IdP's refresh lifetime. `with_insecure_local_cookie` drops the prefix and `Secure` only when every
  allowed origin is local.
- Every endpoint requires the `X-Baukit-Session: 1` header and an `Origin` in the allowed list, and
  the cookie is `SameSite=Strict`. A failed check returns 403 `csrf_rejected`. The router refuses to
  build without allowed origins or with credentials off, and it fails when an allowed origin is not
  on the registrable domain of `public_api_origin`.
- Table `baukit_auth_browser_sessions` holds one row per rotation, grouped by `family_id`. A row
  stores a SHA-256 of the secret. Its refresh token, ID token and grace access token are sealed
  together as one credential-vault v2 record (`seal_record`), keyed by `record_id`, with the row id
  and subject as AAD. A column cannot be swapped in from another row. A managed data key seals the
  record, and a foreign key from `(ring, key_version)` keeps that key until no row uses it. Rotated and
  revoked rows drop their tokens.
- A profile erasure deletes the rows of the subject and keeps the secret hash and the expiry of each
  cookie in `baukit_auth_erased_sessions`, without the subject. A refresh with such a cookie returns 401
  `profile_erased`. Any other unknown cookie gets `session_expired`.
- Refresh locks the row, rotates it and runs in a detached task, so a dropped request cannot lose a
  token the IdP already rotated. Before it calls the IdP it commits a reservation row for the family's
  newest row, because the locks end with a transaction that fails. No other request sends the old
  refresh token while the reservation stands. The task retries a failed commit for up to 5 minutes, one
  attempt at a time. An attempt that takes longer than 5 seconds closes its connection, because the
  database may never answer on it. These retries have turns of their own, because a refresh holds its
  turn while the IdP answers. A
  reservation whose owner is dead or cannot reach the database lapses 10 seconds after another request
  challenged it. A request that took over and did not reach the IdP gives the reservation back. When the family ended meanwhile, the task revokes the new token at the IdP, unless the
  user signed in again, because both logins can share one IdP session. Session-level
  advisory locks were rejected: they end with the connection, which is what fails in an outage, and
  they do not work through a transaction pooler. An old secret works while no newer secret
  of the family got an access token. Inside the newest row's 10-second `GRACE_WINDOW` it gets that row's
  grace access token and no new cookie. After it, the old secret rotates the newest row, for up to
  5 minutes after its own replacement (`LOST_RESPONSE_CAP`). This recovers responses lost after commit,
  also several in a row. Any other reuse revokes the family and the IdP refresh token. A
  logout with any secret of the family ends it, here and at the IdP. When the secret is a reuse, the
  answer is 204 without an end-session URL.
- `exchange` and `refresh` pass two buckets behind the `BrowserSessionRateLimiter` port. They are
  `auth-session-ip` with 30 per minute and burst 10, and `auth-session-id` with 12 per minute and
  burst 4. Logout and `return` use the IP bucket only. `StoreBrowserSessionRateLimiter` in `baukit-ratelimit`
  resolves the client IP through `resolve_client_ip` with `trusted_proxy_hops`, which defaults to 0,
  and buckets IPv6 by prefix. With no socket peer it returns 429 instead of sharing one unknown
  bucket. `BrowserSessionConfig::with_rate_limits` changes the numbers but not the group names. When
  the store is down in closed mode the request gets 503 with `Retry-After: 1`, because no bucket was
  checked.
- `BrowserSessionClient` in `@baukit/auth-web` keeps the access token in memory and refreshes, signs
  out and redeems the code under one lock of `navigator.locks`, sharing the result over
  `BroadcastChannel`. The browser has one session cookie, so a late answer to an old request would
  delete the cookie of a new sign-in. Only its session calls use
  `credentials: 'include'`. `localStorage` holds the account hint `{ subject, signedInAt }` and two
  session counters, and `OidcClient` keeps the time of the last sign-out there, which forces the next login. None of them is a
  token. `sessionStorage` holds the PKCE transaction and two flags about its answer. A callback in a tab
  that started no sign-in is never redeemed. "Create account" first asks the IdP with `prompt=none` whether the
  browser is signed in there, and a code in that answer is never redeemed either. No other sign-in sends
  `prompt=none` as its first request. `@baukit/pwa-web` never caches
  `/auth/session/`, and it stores no page under its own address, which can hold the code of a sign-in return.
- A page whose address holds a one-time code opens again after the sign-in. The browser posts
  `{ returnKey, route }` to `POST /auth/session/return` before it leaves for the IdP, without a session. The
  server seals the route and its expiry with AES-256-GCM and sets `__Host-<name>-return` with the attributes of
  the session cookie and `Max-Age=1800`. HKDF-SHA-256 derives the key from `returnKey`, which is new for each
  hold and lies in the `sessionStorage` of the tab. The cookie name and a version byte are authenticated. The
  server stores nothing, so a route that anyone may call needs no table and no purge. The body has at most
  2 KiB and the route at most 1024 bytes. A successful `exchange` with the same `returnKey` answers
  `returnRoute` and clears the cookie. It leaves a cookie that the key does not open, because another tab can
  own it, and clears an expired one. A failed exchange leaves the cookie for the next try. A malformed
  `returnKey` counts as absent, and nothing about the page changes the status of an exchange. A successful
  logout clears the cookie. The server never uses the route as a `Location` and never logs it. A key
  bound to the OAuth `state` was rejected, because "Create account" sends two requests with two states.
- `SecurityHeadersLayer` in `baukit-http` sets `nosniff`, `no-referrer`, `X-Frame-Options: DENY`, a
  `default-src 'none'` CSP on API responses, and `no-store` on responses to requests with
  `Authorization`. `@baukit/csp` builds the web CSP the templates serve. Scripts never get
  `'unsafe-inline'`.
- On web, the mobile template's `auth-storage.ts` throws `WebTokenStorageRefused`, and OIDC uses the
  same backend routes. Clerk and WorkOS keep their vendor's browser session model. Their
  adapters in `@baukit/auth-web` keep the hint `{ subject, signedInAt }` with the vendor's user ID in
  `localStorage`, without a token, so an outage does not look like a sign-out.
- Keycloak is the development and test IdP. Production signs in with Clerk or WorkOS. See [ADR 0017](0017-identity-providers-and-bearer-verification.md).

## Enforced by

- `rust/crates/baukit-auth/src/browser_session/tests.rs`: `csrf_matrix_rejects_every_incomplete_request`,
  `production_cookie_has_host_prefix_and_secure_attributes`, `same_site_check_uses_the_public_suffix_list`,
  `old_secret_after_the_grace_window_revokes_the_family`, `concurrent_refreshes_make_one_idp_call_and_one_successor`,
  `rate_limits_use_the_ip_and_session_buckets`.
- `rust/crates/baukit-auth/src/browser_session/return_page_tests.rs`:
  `an_exchange_returns_the_held_page_and_clears_its_cookie`,
  `a_cookie_that_the_key_does_not_open_stays_for_its_own_tab`, `a_failed_exchange_keeps_the_page_for_the_next_try`,
  `neither_logs_nor_debug_output_show_the_page_or_its_key`.
- `rust/crates/baukit-auth/src/browser_session/refresh_tests.rs`: `dropped_refresh_request_still_stores_the_rotated_token`,
  `lost_refresh_response_is_recovered_by_the_previous_cookie`, `refresh_response_carries_relative_expiry`.
- `rust/crates/baukit-auth/src/browser_session/pending_rotation_tests.rs`: `a_rotated_token_outlives_a_database_outage`,
  `a_second_tab_does_not_end_the_session_while_a_failed_commit_is_retried`,
  `a_session_that_ends_during_the_retries_stays_ended`.
- `rust/crates/baukit-auth/src/browser_session/record_tests.rs`:
  `v2_rows_reject_tampering_and_v1_rows_written_before_the_migration_still_open`.
- `rust/crates/baukit-ratelimit/src/browser_session.rs`: `missing_peer_is_limited_instead_of_sharing_an_unknown_bucket`.
- `typescript/packages/auth-web/src/browser-session-storage.test.ts`: "never writes a token to
  localStorage, sessionStorage, IndexedDB or the Cache API".
- `typescript/packages/auth-web/src/browser-session-expiry.test.ts`: "trusts expiresIn over expiresAt
  when the server clock is skewed".
- The ast-grep rule `lint/ast-grep/rules/ts-token-web-storage.yml`, run by `baukit check patterns`.
- `models/BffSessionFamily/` models the session family in TLA+, including the recovery after a lost
  response. `residual/LostResponse.cfg` shows the cases that still log the user out.
  `lost_refresh_response_is_recovered_by_the_previous_cookie` tests the recovery in the code.

## Consequences

A stolen access token works for its lifetime, 5 minutes in the template realm. XSS can still act as
the user while the page is open, and the CSP narrows that. Each OIDC backend handles IdP token
traffic and holds sealed refresh tokens, so its credential-vault key is a high-value secret. Web and
API must share a registrable domain. A reload costs one refresh round trip.

## History

- 2026-10-13, commit `20e692df`: `OidcClient` capped its refresh window by the token
  lifetime.
- 2026-11-07, commit `1c56bc0b`: accepted. It replaced browser token storage in `OidcClient`
  and set the endpoints, cookie, CSRF rules, session table and CSP.
- 2026-11-25, commit `fc8e89c7`: refresh became cancel-safe, `expiresIn` joined the response, and an
  unused head can be rotated once to recover a lost response.
- 2026-11-25, commits `3ee7df1f`, `86375d2f` and `426c56a9`: `trusted_proxy_hops` default went
  from 1 to 0, generated servers gained `ConnectInfo`, and the limiter fails closed without a peer.
  Before that, every client of a generated API shared one IP bucket.
- 2026-11-26, commit `60aeee69`: session tokens sealed as one vault v2 record instead of one
  ciphertext per column.
- 2026-11-27: amended to the code. The migration steps and implementation task list were removed.
- 2026-12-13: logout also ends a family whose last refresh response was lost.
- 2026-12-14: a replaced cookie recovers any number of lost responses in a row, until a newer cookie is
  used or 5 minutes after its replacement.
- 2026-12-14: a logout with a reused secret revokes the family. Since `fc8e89c7` it ended nothing, to keep a
  copied old cookie from signing the user out. A refresh with the same copy already did that, and a user
  whose session was taken over could not end it.
- 2026-12-21: the browser redeems the code under the lock of refresh and logout. It waits 45 seconds at most.
- 2026-12-21: a refresh answer no longer restores a session that another tab cleared during the request. A sign-in
  that a reload stopped is reported by a flag in `sessionStorage`. The code and the verifier are not kept for it.
- 2026-12-23: "Create account" asks the IdP with `prompt=none` before it opens the form. Keycloak refuses the link of a
  confirmation mail when the browser is signed in as somebody else. Asking costs one more round trip, during which the
  app shows "Opening registration". The form replaces that page in the history. The native client does not ask, because
  the browser sheet would open twice.
- 2026-12-29: a second cookie carries a page with a one-time code through the sign-in. Before that the person
  landed on the start page and had to open the link again.
