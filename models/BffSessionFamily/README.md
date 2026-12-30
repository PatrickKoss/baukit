# M-03 BffSessionFamily

One BFF session family, the IdP's refresh-token family with reuse detection, and an honest browser with
three tabs sharing one cookie jar. The browser can leave the family by a logout or a second sign-in, and a
purge deletes it afterwards. The commit of a rotated token can fail and the process can die
before it. Settles F-11 and F-27.

## What maps to what

| Model | Code (`rust/crates/baukit-auth/src/browser_session/service.rs` and `service/rotation.rs`) |
|---|---|
| `Begin` | `reserve`: `store.begin()`, which takes the family's advisory lock, and `locked_match` (row lock on the cookie's row) |
| `Replay` | `replay`: a rotated row gets the head's grace access token and no cookie while the head is within `GRACE_WINDOW` and no newer cookie was used. With a newer cookie used, or past `LOST_RESPONSE_CAP`, the family is revoked, locally and at the IdP. `RecoverHead` is the case in between, see below |
| `IdpRefresh` | `rotate_at_idp`: `reserve` commits the reservation, `hold` takes the locks again, and `idp.refresh(refresh_token)` runs inside that transaction; `InvalidGrant` revokes the family (`end_refused`) |
| `pending`, `MayReserve` | the reservation row of the head: `crypto::reservation_id`, `Reservation`. `Lost` is one whose process is gone |
| `BackOff`, `LookAgain` | `reserve` finds another request's reservation: it ends its transaction, waits 25 ms and looks again, for up to a second, and then answers `503`. `presented` keeps the cookie that it brought |
| `Arrive` | the router takes the monotonic time before the rate limits, and then the request waits for its turn, a connection or the lock |
| `GiveWay` | `replay` finds that the request arrived before a newer cookie got an access token, or before the cap passed. It answers `503` (`RotationPending`) and revokes nothing |
| `CommitStore` | `store`: insert successor, `mark_rotated`, `mark_presented`, delete the reservation, commit, `Set-Cookie`. After a failure `store_again` runs it, once `hold` took the locks and found the family alive |
| `StoreFailed` | the commit or a statement before it fails after the IdP rotated. The request keeps the new token and tries again |
| `StoreAbandoned` | `store_again` finds the family ended (`Held::Ended`), stores nothing and revokes the new token at the IdP, unless `signed_in_since` finds a newer family of the user |
| `Look`, `Window`, `Proves` | `reserve`: a request finds the reservation of another one and challenges it, or takes 1.6 s at most (`LOOK_PROVES`) off the challenge that stands. `CHALLENGE_WINDOW` (10 s) is 7 such looks, and the one after them takes over. Looks need the database, so the window does not pass while it is away |
| `Answer` | `answer_challenges`: the task that withdraws the challenges of this instance's reservations |
| `Tick`, `age`, `waited`, `AnswerTicks` | time between two looks, the time in which an owner could have answered, and the most that it needs. An owner answers at most 1.3 s and one round with the database after that is back (`ANSWER_LIMIT` and `KEPT_LIMIT` in `store/answers.rs`), less than the 1.6 s of a look, so one tick |
| `GoAway`, `ComeBack`, `Outages` | the database stops and starts to answer |
| `PutBack` | `release`: the second owner did not reach the IdP, so the first owner's reservation stands again with a fresh window |
| `nextFam` | the user's next family, and whether this one ended the IdP session that single sign-on lets the two share |
| `SignInAgain` | `exchange` without this family's cookie, after a sign-out, a reuse or an erasure ended the family |
| `Crash` | the process dies between the IdP rotation and the commit, or gives up after `LOST_RESPONSE_CAP`. `answering` ends with it |
| `CancelAfterRotate` | the request future dropped (client disconnect) after the IdP rotated |
| `GraceLapse` | the 10 s grace passing |
| `used` | `was_presented` of a row: a refresh with its cookie got an access token |
| `LaterUnused` | `unused_head`: the walk from the presented row to the head finds no presented row |
| `LateDelivery` | a response the browser had given up on sets its cookie after all. No service step |
| `CopiedCookieRefresh` | `refresh` with a copied cookie of any row, with `CopiedCookies` on |
| `Logout` | `logout`: `delete_family` and `revoke_at_idp` when `presented` finds the row current or before an unused head. Otherwise the cookie is a reuse, and `revoke_reused` revokes the family like `replay` does. The response clears the cookie either way |
| `CopiedCookieLogout` | `logout` with a replaced cookie while the browser keeps its newer one: it ends the family, as a refresh with that cookie can |
| `SignIn` | `exchange` with the family's cookie: `revoke_family` of the previous family in the transaction that inserts the next one |
| `Purge` | `purge_browser_sessions` (`store.rs`) deleting a revoked family |
| IdP | rotates on each refresh and revokes the family when a rotated token comes back (Keycloak, Auth0, Okta reuse detection) |

Fixed design, which is the code since commit `fc8e89c7`: `refresh` runs the IdP call and the store in a
`tokio::spawn` task that survives cancellation. `CancelAfterRotate` does not exist there. The reservation came
later, see "Failed commit after the IdP rotated".

The next family after a `SignIn` is a run of its own, so `cookie` becomes 0 and this family ends there. The
model keeps only `nextFam` of it and assumes that both share one IdP session. A sign-in does not revoke the previous refresh token at the IdP. It stays valid there until the IdP expires it,
but the revoked rows dropped their sealed copy, so nothing can send it any more.

Not modelled: a presentation that fails because the IdP is down, which the service doesn't mark as used, `erase_subject_browser_sessions` (see below), and the purge of a family whose idle or absolute lifetime ended, because the
model has no clock for them.

`erase_subject_browser_sessions` waits for the open transactions of the subject, also for one that is open during the
IdP call, and then deletes the rows (`erasure_tests.rs`). It does not wait for a request that has no transaction open,
which is one between the commit of its reservation and `hold`, or between two attempts to store. That request finds the
family ended and stores nothing (`an_erasure_between_the_reservation_and_the_idp_call_ends_the_refresh`,
`an_erasure_or_purge_takes_the_reservation_along`).

`erase_profile_browser_sessions` also keeps the secret hashes of the family until their cookies expire, so that a later
refresh is refused with `profile_erased`. That changes the reason of a refusal, not whether a session lives, so this
model leaves it out. `erased_session_tests.rs` checks it, and `ErasedPartitionOwner` has what the device does with it.

## Invariants

- `OneLiveHead`: at most one unrotated row in a live family.
- `NoAccessForRevokedFamily`: no access token is issued for a revoked family.
- `NoAccessForOlderCookie`: once a cookie got an access token, no older cookie gets one. This is the reuse
  detection that lost responses must not weaken.
- `StoreTracksIdp` (fixed configs): with no refresh in flight and no reservation, the stored token is the IdP's current one.
- `HonestNeverLoggedOut`: an honest browser that only retries is never logged out. The plan lists this as a
  liveness property; "never" makes it a safety property, so TLC checks it as an invariant.

- `SignInEndsFamily`: after a second sign-in the first family is revoked or deleted.
- `LogoutEndsFamily`: after a logout with any cookie of the family, the family is revoked or deleted, and the
  IdP refuses its token. While a reservation stands, only the request that made it knows the live token, and
  `StoreAbandoned` revokes it. Once the user signed in again it drops the token instead.
  See "Logout after a lost response".
- `EndedStaysEnded`: no row is stored after the family ended, also when a sign-out or a second sign-in falls
  between a failed commit and its retry.
- `NextFamilyStays`: a request of the ended family does not revoke the IdP session that the next family uses.
- `PurgeKeepsLiveFamily`: rows go only after a revocation or a logout.
- `LiveOwnerKeepsHead` (`_outages_fixed`): no request takes over the head of an owner that lives.
- `ReuseEndsFamily` (`_copied_cookie_fixed` and `_crash_fixed`, an action property): a cookie that arrives after
  a newer one was used ends the family.
- `DeadOwnerIsReplaced` (`_dead_owner_fixed`, a liveness property): the reservation of a dead process does not
  stand for ever while a browser asks.

## Configs

| Config | Expect |
|---|---|
| `BffSessionFamily.cfg` | pass |
| `BffSessionFamily_current.cfg` | violation of `HonestNeverLoggedOut` |
| `BffSessionFamily_second_family_current.cfg` | violation of `SignInEndsFamily`: the sign-in before `fc8e89c7`, which left the first family alive |
| `BffSessionFamily_one_recovery_current.cfg` | violation of `HonestNeverLoggedOut`: a recovery that works for one lost response only |
| `BffSessionFamily_lostresponse_fixed.cfg` | pass: every invariant with `ResponseLoss` and `GraceCanLapse` on, so `RecoverHead` runs after any number of losses in a row |
| `BffSessionFamily_cap_fixed.cfg` | pass: the same with `CapCanLapse` on, without `HonestNeverLoggedOut` |
| `BffSessionFamily_copied_cookie_fixed.cfg` | pass: the same with `CopiedCookies` on, so somebody refreshes with copies of any cookie. Without `HonestNeverLoggedOut`, because a thief who takes over the head makes the browser's cookie a reuse |
| `BffSessionFamily_failed_commit_current.cfg` | violation of `HonestNeverLoggedOut`: a commit that fails and is retried without a reservation (`Design = "unreserved"`) |
| `BffSessionFamily_failed_commit_fixed.cfg` | pass: every invariant with `CommitFails`, `ResponseLoss` and `GraceCanLapse` on |
| `BffSessionFamily_one_look_current.cfg` | violation of `HonestNeverLoggedOut`: a request that was held up treats its cookie as one that just arrived (`Design = "one_look"`) |
| `BffSessionFamily_crash_fixed.cfg` | pass: the same with `ProcessDies`, `CapCanLapse` and `CopiedCookies` on, without `HonestNeverLoggedOut`. |
| `BffSessionFamily_outages_fixed.cfg` | pass: `HonestNeverLoggedOut` and `LiveOwnerKeepsHead` with two outages of any length and `AnswerTicks = 1`. Three outages in one challenge fail. With 2 ticks one outage passes and two fail, and with 3 ticks one fails |
| `BffSessionFamily_dead_owner_fixed.cfg` | pass: `DeadOwnerIsReplaced` with `ProcessDies` and an outage. Two rows and `Window = 3` keep it at half a minute |
| `residual/LostResponse.cfg` | violation of `HonestNeverLoggedOut`, not run in CI (see below) |

Tabs t1 to t3, up to 5 rows, or 4 with a failed commit or a crash. `check.sh` runs every `<Name>_*_fixed.cfg` as a config that must pass.
The larger configs use `VIEW Relevant`. It leaves out the cookie that an ended request brought and a new token that is
stored or given up. No action, invariant or action property reads them, so states that differ only there behave the
same.

`BffSessionFamily.cfg` and `BffSessionFamily_current.cfg` assume the browser receives every response it waits for and
retries within the grace window.

## Counterexample on the current design

`Design = "current"` models the code before `fc8e89c7`. Tab t2 refreshes. The IdP rotates token 1 to token 2. The client disconnects before commit, so the
transaction rolls back and the row still holds token 1. t2 retries with the same cookie, the server sends
token 1 to the IdP, reuse detection revokes the family, and the user is logged out.

## Failed commit after the IdP rotated

`Design = "unreserved"` models the code before the reservation. Tab t1 refreshes and the IdP rotates token 1 to
token 2. The commit fails, which also ends the transaction's locks. Before t1 tries again, t2 locks the row,
finds token 1 and sends it. Reuse detection revokes the family, and the user is logged out.

Only t1 knows token 2 until it is stored, so the lock has to outlive the transaction. `reserve` commits a row
for that before the IdP call. While it stands, no other request calls the IdP for that head. The owner looks at
the family again before each attempt, so `CommitStore` from `retrying` needs a live family.

A process that dies there takes token 2 with it. Its reservation (`Lost`) lapses, and the next refresh sends
token 1. If the IdP had rotated, that refresh logs the user out, so `BffSessionFamily_crash_fixed.cfg` leaves
`HonestNeverLoggedOut` out. After a crash and a logout, token 2 stays valid at the IdP until it expires, but
nobody has it.

An owner that is alive answers. The database can be away for longer than the window, so elapsed time does not show
that an owner is dead. A look takes at most 1.6 s off the challenge, however long ago the last one was, and only a
look that commits counts. While the database answers, the owner's task withdraws the challenge once a second. So a
challenge lapses only when seven looks and the takeover reach the database in a row and no answer does. The owner
needs one tick of a reachable database to answer. `Window = 7` stands two outages in one challenge and not three.
An owner that needed two ticks would stand only one.

A takeover from an owner that lives needs more than that. The owner keeps token 2 then, and stores it when nobody
rotated the head in between. When the second request did not reach the IdP, `PutBack` gives the reservation back to
the first owner.

Not modelled: a sign-in on another device
before this family ended, and a sign-in whose commit comes after `StoreAbandoned` although its IdP login came
before. In the last case the revocation can end the new session. A `503` after the last poll is
no step of its own: a tab that is `waiting` may begin again.

`pending_rotation_tests.rs` checks the same in the code, in memory and on PostgreSQL.
`tabs_that_race_a_failed_commit_stay_signed_in_at_keycloak` runs the schedule against Keycloak.

## A newer cookie used while a request is held up

`Design = "one_look"` models the code before `GiveWay`, which judged a cookie by the time of the look. Tabs t1 and t2
send cookie 1 at the same time. t2 waits, for a connection or for the reservation of t1. t1 stores row 2, and the
browser uses cookie 2 at once. t2 looks, finds cookie 2 used, and revokes the family.

t2 arrived before anybody used cookie 2, so its cookie proves no theft. The service keeps the time of the arrival and
compares it with `last_used_at` of the first newer row that was used, on the database's clock. An earlier arrival gives
way and gets nothing. A thief who sends a copy at the same moment gets the same `503`, and the next request with that
copy ends the family. `held_up_tests.rs` checks both.

A request that is held up in the network has no earlier arrival to show, so a newer cookie that was used by then makes
it a reuse. `Arrive` and `Begin` take the browser's cookie, so the model leaves that out, as `LateDelivery` leaves out
its counterpart in the browser.

## Lost response after commit

The detached store commits the new row, but the browser never sees the `Set-Cookie`. Its cookie now points at
a rotated row. A retry within the 10 s grace gets the grace access token but no new cookie. After the grace,
`replay` returns the unused head as the row to rotate, and the refresh rotates it at the IdP and issues a new
cookie.

That response can get lost too, so the rule covers any number of losses in a row. `unused_head` follows
`rotated_to` from the presented row to the head and gives up at the first row that is revoked or whose cookie
got an access token (`was_presented`). `may_recover` then requires all of the following:

- the head's grace window has passed;
- at most `LOST_RESPONSE_CAP` (5 minutes) has passed since the presented row was replaced;
- the head is within its idle and absolute expiry.

A recovery marks the presented row as used, not the head it rotates, because nobody presented the head's cookie.
The cap counts from the first lost response and a recovery does not restart it. Otherwise somebody with a copied
cookie could keep refreshing with it and never use a newer one, so nothing would show the copy.

`RecoverHead(t)` in `BffSessionFamily.tla` is that path. It fires for a locked tab while `LaterUnused` holds for
its cookie and the head's grace is closed. The IdP rotates the head's token, or revokes the family when it
already did. `GraceLapse(r)` closes a row's grace window. The model has no clock, so `CapCanLapse` says whether
the 5 minutes may pass: a retry past them is the revoking `Replay`.

`two_lost_refresh_responses_in_a_row_keep_the_session` and the tests after it in `refresh_tests.rs` check the
same in the code.

What is still a residual:

- A browser that retries with the old cookie more than 5 minutes after the first lost response is logged out.
  The family is revoked, locally and at the IdP. `residual/LostResponse.cfg` turns on `CapCanLapse` and TLC
  reports it. Run it with `tlc2.TLC -deadlock -config residual/LostResponse.cfg BffSessionFamily.tla` from this
  directory.
- Once the browser has used a newer cookie, the old one revokes the family, as reuse detection intends.
  `previous_cookie_after_the_head_was_used_still_revokes_the_family` checks this. A late response that puts an
  old cookie back after a newer one was used, or sent in a refresh that still waits or retries, therefore logs the
  browser out. `LateDelivery` leaves it out.
- Somebody who copied the old cookie can refresh with it until a newer cookie is used or the cap passes.

## Logout after a lost response

A refresh commits row 2 and the response gets lost, so the cookie still names row 1. The grace window passes
and the user logs out. Row 2 is an unused head, so `logout` ends the
family and revokes its token at the IdP. `LogoutEndsFamily` in `BffSessionFamily_lostresponse_fixed.cfg`
checks this, and `logout_after_a_lost_refresh_response_ends_the_family` tests it.

`logout_after_two_lost_refresh_responses_ends_the_family` tests it for two losses.

`Logout` and `CopiedCookieLogout` take `inCap`, which is false once the 5 minute cap has passed. After the cap,
or once a newer cookie was used, the cookie is a reuse. The logout then revokes the family and its token at the
IdP, as `Replay` does, and answers `204` without an end-session URL.
`logout_past_the_lost_response_cap_revokes_the_family` and
`logout_with_a_replaced_cookie_revokes_the_live_family` test the two cases.

A copied old cookie can therefore end the session by a logout at any time. It gains nothing by that, because a
refresh with the same copy already ends the family. Until 0.46.0 such a logout ended nothing. A thief who took
over the session then kept it when the user logged out, which
`logout_ends_a_session_that_a_copied_cookie_took_over` tests.

A logout only reaches the family of its own cookie. When it arrives after a new sign-in, the new family stays,
which `a_late_logout_of_the_previous_session_keeps_the_new_one` tests.

## Paired test

C-07 (auth-web `BrowserSessionClient` command model) and a service test that cancels `refresh` after the IdP
call and checks the next refresh succeeds.

## Trace validation

`BffSessionFamilyTrace.tla` checks a trace against the fixed design with `ResponseLoss` on and
`GraceCanLapse` and `CapCanLapse` on (`BffSessionFamilyTrace.cfg`, three tabs, `MaxRows = 64`). Nothing is silent.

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
| `BackOff` | `BackOff(t)` | `reserve`, after `Begin`, at the first wait of a refresh. Later polls that wait again log nothing | `family`, `tab` | none |
| `LookAgain` | `LookAgain(t)` | in place of `Begin`, before the next event of a refresh that waited | `family`, `tab` | none |
| `GiveWay` | `GiveWay(t)` | `replay`, when a refresh that waited cannot rotate its cookie any more. A refresh that was held up before its first look logs nothing | `family`, `tab` | none |
| `Replay` | `Replay(t)` | `replay`: a grace replay (`access`) or a revoke after a reuse or past the cap (`loggedOut`, after the commit) | `family`, `tab` | `access`, `loggedOut` |
| `IdpRefresh` | `IdpRefresh(t)` | after `idp.refresh` returns, or after `invalid_grant` revoked the family | `family`, `tab` | `idpCur` (driver only), `loggedOut` |
| `CommitStore` | `CommitStore(t, d)` | after the rotation committed | `family`, `tab` | `nrows`, and `delivered` and `cookie` from the driver |
| `GraceLapse` | `GraceLapse(r)` | before the `Replay`, `RecoverHead` or `Logout` that found an unused head `r` past its grace, once per row | `family`, `row` | none |
| `Logout` | `Logout(t)`, or `CopiedCookieLogout(k)` when the cookie is not the browser's | `logout`, after the commit: `gone` when it deleted the rows, `revoked` when a reused cookie revoked them; `GraceLapse` comes first when the head is unused and past its grace window | `family`, `tab` | `cookie`, `gone`, `revoked` |
| `SignIn` | `SignIn(t)` | `exchange`, after the commit that revoked the previous cookie's family | `family`, `tab` | `cookie`, `revoked` |
| `Purge` | `Purge` | a test that runs `purge_browser_sessions` and reads the rows back | `family` | `gone` |
| `StoreFailed` | `StoreFailed(t)` | `refresh_detached`, once per refresh, after the first attempt to store failed | `family`, `tab` | none |
| `StoreAbandoned` | `StoreAbandoned(t)` | `store_again`, when the family ended before the retry | `family`, `tab` | none |
| `RecoverHead` | `RecoverHead(t)` | `rotate_at_idp`, after the IdP rotated the head, or after `invalid_grant` revoked the family (`loggedOut`) | `family`, `tab` | `loggedOut` |

`Begin`, `CommitStore` and the revoking `Replay` and `IdpRefresh` follow a database commit. `revoked` and
`committed` in `trace.rs` are the only places that log them.

The service cannot tell browser tabs apart. Each refresh takes the lowest free tab of t1 to t3 when it
starts and frees it when it ends, so refreshes in flight at once log different tabs. The pool is per
process, not per family, because the family is known only after the row lock, and taking a tab there could
deadlock with a revoke. A refresh that waits for a retry or a reservation keeps its tab. A fourth concurrent refresh logs tab `overflow`, which is not in `Tabs`, so the
trace spec rejects it instead of matching it to a wrong tab. The service numbers a family's rows in commit
order in process memory. A refresh holds a trace lock from start to end, except while it sleeps between two
attempts or polls for a reservation, so the lines of two steps never interleave. Two processes, or an API with more than one replica, give lines in no common order.
Families the process never saw exchanged are skipped.

A product turns it on with the `trace-validation` feature and
`BrowserSessionState::with_trace(SessionTrace::from_env("api")?)`. Without the feature `SessionTrace` is a
zero-sized type and every call is an empty ready future.

`bff_session_service_trace_matches_the_model` sends lost responses and refreshes through a router built with
`with_trace` and writes `BffSessionFamily/bff_session_service-<seed>.ndjson` for 10 seeds. Its own code logs
nothing.

`bff_session_grace_lapse_trace_matches_the_model` moves the `FakeClock` past the grace window after a
lost response. Seed 1 retries after 30 s and logs `GraceLapse`, `RecoverHead` and `CommitStore`; seed 2
retries after 6 minutes and logs `GraceLapse` and a revoking `Replay`; seed 3 loses the recovery too and
recovers again. No seed lets the IdP refuse the recovery: the model has no action for an
IdP that ends its own session. `a_recovery_that_the_idp_refuses_ends_the_session` tests that path.
`bff_session_concurrent_refreshes_take_two_tabs` sends two refreshes of one cookie at once, and checks that
the trace has tabs t1 and t2. The trace config sets `GraceCanLapse = TRUE`.

`bff_session_failed_commit_trace_matches_the_model` lets the commit after the IdP rotation fail while a second
tab waits. Seed 1 fails a refresh, seed 2 a recovery, and in seed 3 the second tab logs out before the retry.
`bff_session_second_look_trace_matches_the_model` lets the browser use the new cookie before the second tab looks
again, after a refresh and after a recovery.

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
`service_grace_lapse_past_cap_revokes.ndjson` are lapse seeds 1 and 2,
`service_two_lost_responses_recover_twice.ndjson` is seed 3, `service_second_loss_revokes_rejected_at_11.ndjson` is
seed 3 with a service that revokes the family at the second loss, and
`service_concurrent_refreshes_two_tabs.ndjson` is the concurrent test.
`service_recover_without_lapse_rejected_at_5.ndjson` drops the `GraceLapse` line, so `RecoverHead` finds the
grace still open. `service_tab_overflow_rejected_at_4.ndjson` renames t2 to `overflow`.
`second_sign_in_keeps_first_family_rejected_at_4.ndjson` and `stale_logout_deletes_live_family_rejected_at_7.ndjson`
are the two halves of F-27 as the code before `fc8e89c7` ran them: a second sign-in that left the first family
usable, and a logout with an old cookie that deleted a session whose new cookie was in use, without treating it
as a reuse. `second_sign_in_then_purge.ndjson` is
the first schedule with today's code, followed by a purge. `stale_logout_revokes_live_family.ndjson` is driver seed 5 of
`bff_session_end`, where somebody with a copied old cookie logs out and the family is revoked.
`stale_logout_keeps_live_family_rejected_at_7.ndjson` is the same seed in 0.46.0, where the logout ended nothing
and logged neither `gone` nor `revoked`.
`logout_after_lost_response_ends_family.ndjson` is seed 3, a logout 30 s after a lost response.
`purge_of_live_family_rejected_at_4.ndjson` is a purge that deletes a family in use.
`service_failed_commit_keeps_session.ndjson`, `service_failed_recovery_commit_keeps_session.ndjson` and
`service_failed_commit_then_logout_stores_nothing.ndjson` are failed-commit seeds 1 to 3. Two more are seeds 1 and 3
edited by hand: in `failed_commit_second_tab_refreshes_rejected_at_5.ndjson` the second tab reaches the IdP before
the retry, as without the reservation, and in `failed_commit_restores_ended_session_rejected_at_5.ndjson` the retry
stores its row after the logout.
`service_second_look_gives_way.ndjson` and `service_second_look_at_recovered_head_gives_way.ndjson` are second-look
seeds 1 and 2. In `service_second_look_revokes_rejected_at_11.ndjson` the waiting tab revokes the family instead, as
the code did before `GiveWay`.
`logout_from_refreshing_tab_rejected_at_7.ndjson` is edited by hand too: a logout with a replaced cookie names the tab
of a refresh that still retries its commit. A request never takes the tab of another one that runs.

What the trace spec accepts on purpose about a `Logout`:

- Any idle tab. The service cannot see browser tabs, so `tab` is a slot of the pool, and idle slots are alike.
- The old or the new cookie after a `CommitStore` without `delivered`. The service does not know whether the
  response arrived. The cookie of the `Logout` is the first line that shows it.
- `gone` or `revoked` for an unused head past its grace. Which one is right depends on `LOST_RESPONSE_CAP`, which the
  model leaves open (`inCap`). The service could log only its own decision, so the line would confirm itself.
  `logout_past_the_lost_response_cap_revokes_the_family` in `refresh_tests.rs` covers the limit with a `FakeClock`.
