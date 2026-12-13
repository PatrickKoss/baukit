# M-03 BffSessionFamily

One BFF session family, the IdP's refresh-token family with reuse detection, and an honest browser with
three tabs sharing one cookie jar. The browser can leave the family by a logout or a second sign-in, and a
purge deletes it afterwards. Settles F-11 and F-27.

## What maps to what

| Model | Code (`rust/crates/baukit-auth/src/browser_session/service.rs`) |
|---|---|
| `Begin` | `refresh`: `store.begin()` and `locked_match` (row lock on the cookie's row) |
| `Replay` | `replay`: a rotated row within `GRACE_WINDOW` gets the successor's grace access token and no cookie; after it the family is revoked, locally and at the IdP. The model does not include the unused-head path, see below |
| `IdpRefresh` | `idp.refresh(refresh_token)` inside the open transaction; `InvalidGrant` revokes the family |
| `CommitStore` | `rotate`: insert successor, `mark_rotated`, commit, `Set-Cookie` |
| `CancelAfterRotate` | the request future dropped (client disconnect) or the commit failing after the IdP rotated |
| `GraceLapse` | the 10 s grace passing |
| `Logout` | `logout`: `delete_family` and `revoke_at_idp` when `is_current` holds for the presented row, nothing otherwise. The response clears the cookie either way |
| `CopiedCookieLogout` | `logout` with a replaced cookie past its grace while the browser keeps its newer one: it ends nothing |
| `SignIn` | `exchange` with the family's cookie: `revoke_family` of the previous family in the transaction that inserts the next one |
| `Purge` | `purge_browser_sessions` (`store.rs`) deleting a revoked family |
| IdP | rotates on each refresh and revokes the family when a rotated token comes back (Keycloak, Auth0, Okta reuse detection) |

Fixed design, which is the code since commit `fc8e89c7`: `refresh` runs the IdP call and the store in a
`tokio::spawn` task that survives cancellation, and a failed commit retries with the new token up to
`STORE_ATTEMPTS` (3) times. `CancelAfterRotate` does not exist there.

The next family after a `SignIn` is a run of its own, so `cookie` becomes 0 and this family ends there. A
sign-in does not revoke the previous refresh token at the IdP. It stays valid there until the IdP expires it,
but the revoked rows dropped their sealed copy, so nothing can send it any more.

Not modelled: attacker replays, and the purge of a family whose idle or absolute lifetime ended, because the
model has no clock.

## Invariants

- `OneLiveHead`: at most one unrotated row in a live family.
- `NoAccessForRevokedFamily`: no access token is issued for a revoked family.
- `StoreTracksIdp` (fixed config): with no refresh in flight, the stored token is the IdP's current one.
- `HonestNeverLoggedOut`: an honest browser that only retries is never logged out. The plan lists this as a
  liveness property; "never" makes it a safety property, so TLC checks it as an invariant.

- `SignInEndsFamily`: after a second sign-in the first family is revoked or deleted.
- `LogoutEndsFamily`: after a logout the family is revoked or deleted, and the IdP refuses its token. It needs
  a browser that received every response, see "Logout after a lost response".
- `PurgeKeepsLiveFamily`: rows go only after a revocation or a logout.

## Configs

| Config | Expect |
|---|---|
| `BffSessionFamily.cfg` | pass |
| `BffSessionFamily_current.cfg` | violation of `HonestNeverLoggedOut` |
| `BffSessionFamily_second_family_current.cfg` | violation of `SignInEndsFamily`: the sign-in before `fc8e89c7`, which left the first family alive |
| `BffSessionFamily_lostresponse_fixed.cfg` | pass: `OneLiveHead`, `NoAccessForRevokedFamily`, `StoreTracksIdp`, `SignInEndsFamily` and `PurgeKeepsLiveFamily` with `ResponseLoss` and `GraceCanLapse` on, so `RecoverHead` runs |
| `residual/LostResponse.cfg` | violation of `HonestNeverLoggedOut`, not run in CI (see below) |

Tabs t1 to t3, up to 5 rows. `check.sh` runs every `<Name>_*_fixed.cfg` as a config that must pass.
`BffSessionFamily.cfg` and `BffSessionFamily_current.cfg` assume the browser receives every response it waits for and
retries within the grace window.

## Counterexample on the current design

`Design = "current"` models the code before `fc8e89c7`. Tab t2 refreshes. The IdP rotates token 1 to token 2. The client disconnects before commit, so the
transaction rolls back and the row still holds token 1. t2 retries with the same cookie, the server sends
token 1 to the IdP, reuse detection revokes the family, and the user is logged out.

## Lost response after commit

`residual/LostResponse.cfg` turns on `ResponseLoss` and `GraceCanLapse`. The detached store commits the new
row, but the browser never sees the `Set-Cookie`. Its cookie now points at a rotated row. In the model, a
retry within the 10 s grace gets the grace access token but no new cookie, and the first refresh after the
grace window revokes the family unless `RecoverHead` applies. TLC still reports a violation for the
residuals listed below. Run it with
`tlc2.TLC -deadlock -config residual/LostResponse.cfg BffSessionFamily.tla` from this directory.

The code now handles this case. In `replay`, when the presented row's successor is an unused head,
`rotate_unused_head` refreshes that head at the IdP and issues a new cookie instead of revoking the family.
`is_unused_head` requires all of the following:

- the successor is not rotated and not revoked;
- its grace window has passed;
- at most `LOST_RESPONSE_CAP` (5 minutes) has passed since the successor was created;
- it is within its idle and absolute expiry.

`lost_refresh_response_is_recovered_by_the_previous_cookie` in `refresh_tests.rs` checks a retry 30 s
after the lost response.

`RecoverHead(t)` in `BffSessionFamily.tla` is that path. It fires for a locked tab whose cookie's successor
is the last row, not rotated, with its grace closed. The IdP rotates that head's token, or revokes the
family when it already did. `GraceLapse(r)` closes a row's grace window. The model has no clock, so the
5 minute cap is not a guard: a retry past it is the lapsed `Replay`.

What is still a residual:

- A browser that retries with the old cookie more than 5 minutes after the lost response is logged out.
  The family is revoked, locally and at the IdP.
- Two lost responses in a row. After the first recovery the old cookie's successor is rotated, so it is no
  longer an unused head, and a retry past its grace window revokes the family.
- Once the browser has used the new head, the old cookie revokes the family, as reuse detection intends.
  `previous_cookie_after_the_head_was_used_still_revokes_the_family` checks this.

## Logout after a lost response

A refresh commits row 2 and the response gets lost, so the cookie still names row 1. The grace window passes
and the user logs out. Row 2 is an unused head, as `is_unused_head` above defines it, so `logout` ends the
family and revokes its token at the IdP. `LogoutEndsFamily` in `BffSessionFamily_lostresponse_fixed.cfg`
checks this, and `logout_after_a_lost_refresh_response_ends_the_family` tests it.

`Logout` and `CopiedCookieLogout` take `inCap`, which says whether the 5 minute cap has passed. Two limits
remain, and the model calls such a logout `"late_logout"`:

- After the cap, the logout ends nothing. Row 2 stays live in the store and at the IdP until its idle
  expiry, though no browser holds its cookie. `logout_past_the_lost_response_cap_keeps_the_family` tests it.
- After two lost responses in a row, the cookie's successor is rotated, so the logout ends nothing either.

The rule has a cost. Somebody who copied the old cookie can end the session between 10 seconds and 5 minutes
after a refresh, as long as the browser has not used its new cookie. The server cannot tell the two cases
apart. A refresh with that copied cookie could already take over the unused head, so the copy gains no
access it lacked before. Once the browser has used the new cookie, the old one ends nothing, which
`logout_with_a_stale_rotated_cookie_keeps_the_live_family` tests.

## Paired test

C-07 (auth-web `BrowserSessionClient` command model) and a service test that cancels `refresh` after the IdP
call and checks the next refresh succeeds.

## Trace validation

`BffSessionFamilyTrace.tla` checks a trace against the fixed design with `ResponseLoss` on and
`GraceCanLapse` on (`BffSessionFamilyTrace.cfg`, three tabs, `MaxRows = 64`). Nothing is silent.

The driver is `rust/crates/baukit-auth/src/browser_session/trace_tests.rs`, a unit test so it can use the
in-crate `MemoryStore`, `FakeClock` and request helpers. It sends refreshes through the real router and
service. Its IdP has one live refresh token and revokes the family when a rotated token comes back, which
`FakeIdp` does not do. A lost response is a request the browser aborts once the IdP rotated; the jar keeps
the old cookie. `MemoryStore::begin` holds the store lock for the whole transaction, as `FOR UPDATE` does, so
the driver sends one refresh at a time and the model's other tabs wait at `Begin`. `model-traces` runs 10
seeds (`baukit-auth:lib/trace_tests` in `scripts/ci-gate.sh`).

Every line comes from `browser_session/trace.rs`: `SessionTrace` for the service and its `lines` module,
which the driver calls too. Lines carry the family id in `args.family`, and
`BffSessionFamilyTrace.project` splits a trace on it, so each family is checked on its own.

| Event | Model action | Emitted by `SessionTrace` | `args` | `state` |
|---|---|---|---|---|
| `Begin` | `Begin(t)` | `refresh_detached` once the refresh resolved, before its `Replay` or `IdpRefresh` | `family`, `tab` | `cookie` and `nrows`, when known |
| `Replay` | `Replay(t)` | `replay`: a grace replay (`access`) or a revoke after a replay outside grace (`loggedOut`, after the commit) | `family`, `tab` | `access`, `loggedOut` |
| `IdpRefresh` | `IdpRefresh(t)` | after `idp.refresh` returns, or after `invalid_grant` revoked the family | `family`, `tab` | `idpCur` (driver only), `loggedOut` |
| `CommitStore` | `CommitStore(t, d)` | after the rotation committed | `family`, `tab` | `nrows`, and `delivered` and `cookie` from the driver |
| `GraceLapse` | `GraceLapse(r)` | before the `Replay` or `RecoverHead` of a refresh that found row `r`'s grace passed, once per row | `family`, `row` | none |
| `Logout` | `Logout(t)`, or `CopiedCookieLogout(k)` when the cookie is not the browser's | `logout`, after the commit or when a stale cookie ended nothing; `GraceLapse` comes first for a cookie past its grace window | `family`, `tab` | `cookie`, `gone` |
| `SignIn` | `SignIn(t)` | `exchange`, after the commit that revoked the previous cookie's family | `family`, `tab` | `cookie`, `revoked` |
| `Purge` | `Purge` | a test that runs `purge_browser_sessions` and reads the rows back | `family` | `gone` |
| `RecoverHead` | `RecoverHead(t)` | `rotate_unused_head`, after the IdP rotated the head | `family`, `tab` | `loggedOut` |

`Begin`, `CommitStore` and the revoking `Replay` and `IdpRefresh` follow a database commit. `revoked` and
`committed` in `trace.rs` are the only places that log them.

The service cannot tell browser tabs apart. Each refresh takes the lowest free tab of t1 to t3 when it
starts and frees it when it ends, so refreshes in flight at once log different tabs. The pool is per
process, not per family, because the family is known only after the row lock, and taking a tab there could
deadlock with a revoke. A fourth concurrent refresh logs tab `overflow`, which is not in `Tabs`, so the
trace spec rejects it instead of matching it to a wrong tab. The service numbers a family's rows in commit
order in process memory. A refresh holds a trace lock from start to end, so lines from one process never
interleave. Two processes, or an API with more than one replica, give lines in no common order.
Families the process never saw exchanged are skipped.

A product turns it on with the `trace-validation` feature and
`BrowserSessionState::with_trace(SessionTrace::from_env("api")?)`. Without the feature `SessionTrace` is a
zero-sized type and every call is an empty ready future.

`bff_session_service_trace_matches_the_model` sends lost responses and refreshes through a router built with
`with_trace` and writes `BffSessionFamily/bff_session_service-<seed>.ndjson` for 10 seeds. Its own code logs
nothing.

`bff_session_grace_lapse_trace_matches_the_model` moves the `FakeClock` past the grace window after a
lost response. Seed 1 retries after 30 s and logs `GraceLapse`, `RecoverHead` and `CommitStore`; seed 2
retries after 6 minutes and logs `GraceLapse` and a revoking `Replay`.
`bff_session_concurrent_refreshes_take_two_tabs` sends two refreshes of one cookie at once, and checks that
the trace has tabs t1 and t2. The trace config sets `GraceCanLapse = TRUE`.

`bff_session_end_trace_matches_the_model` ends a family in every way a browser can, one per seed, and
`bff_session_purge_trace_matches_the_model` runs the purge on PostgreSQL after a second sign-in.

Goldens in `traces/`: `lost_response_then_grace_replays.ndjson` is driver seed 1.
`refresh_not_detached_rejected_at_30.ndjson` is driver seed 1 with `refresh` awaiting `refresh_detached` inline
instead of in `tokio::spawn` (the code before `fc8e89c7`). The aborted request rolls back, the row count
stays at 10, and line 30 (`CommitStore` with `nrows` 10) is rejected. The driver also fails on its own there:
the next refresh sends the rotated token and the IdP logs the browser out.
`service_lost_responses_then_grace_replays.ndjson` is service seed 1, and
`service_refresh_not_detached_rejected_at_32.ndjson` is the same mutation written by the service: line 32 is an
`IdpRefresh` that logs the browser out. `service_grace_lapse_recovers_head.ndjson` and
`service_grace_lapse_past_cap_revokes.ndjson` are the two lapse seeds, and
`service_concurrent_refreshes_two_tabs.ndjson` is the concurrent test.
`service_recover_without_lapse_rejected_at_5.ndjson` drops the `GraceLapse` line, so `RecoverHead` finds the
grace still open. `service_tab_overflow_rejected_at_4.ndjson` renames t2 to `overflow`.
`second_sign_in_keeps_first_family_rejected_at_4.ndjson` and `stale_logout_deletes_live_family_rejected_at_8.ndjson`
are the two halves of F-27 as the code before `fc8e89c7` ran them: a second sign-in that left the first family
usable, and a logout with an old cookie that deleted a session whose new cookie was in use. `second_sign_in_then_purge.ndjson` is
the first schedule with today's code, followed by a purge. `stale_logout_keeps_live_family.ndjson` is driver seed 5 of
`bff_session_end`, where somebody with a copied old cookie logs out and the browser keeps its session.
`logout_after_lost_response_ends_family.ndjson` is seed 3, a logout 30 s after a lost response.
`purge_of_live_family_rejected_at_4.ndjson` is a purge that deletes a family in use.
