# M-07 ClientAccountSwitch

One device with several tabs sharing a session token, the lifecycle of the tab under test, a partition with
an outbox per subject, server-side erasure, and this device's own erasure flow. Settles F-38, F-53 and F-54.
A second specification covers the services that keep a user of their own: the store, the push server and
analytics. A third one covers the API requests that api-runtime repeats after a 401 or a 503.

## What maps to what

| Model | Code (`typescript/packages`) |
|---|---|
| `SignIn`, `SignOut` | a sign-in or sign-out in any tab; the token changes now and the broadcast arrives later. A sign-out counts once the client dropped its session. One that failed leaves the account signed in and takes no step |
| `Deliver` | the tab applying the broadcast: `ScopedPersistenceLifecycle.selectSubject` or `clear` (`data-contracts/src/scoped-lifecycle.ts`) |
| `Request`, `Respond` | `api-runtime/src/fetch.ts`; a 401 `profile_erased` fires `onProfileErased`, the template calls `clearSession` with the erased profile, and the event of the ended session leads to `handleProfileErased` |
| the stale check of `Respond` | `RequestAccount.isRefusalOfCurrentProfile` (`api-runtime/src/account.ts`) |
| `handleProfileErased` (current) | erases `lastSelectedPartition`, with no subject and no session check |
| `Recheck`, `Push` | `recheckServerSubjectBeforeSyncAdoption` then `adopt()` (`data-contracts/src/identity.ts`); the push reads the token at send time |
| `EraseStart`, `EraseServerCall`, `EraseLocalDelete` | `data-contracts/src/erasure.ts`: stop sync, server erase, local delete; today the erased flag lives in memory |
| `ConfirmErased` | `data-contracts/src/erasure.ts` stores `confirmed` after the receipt. It is optional, because the local delete also runs when that write fails |
| `FinishMarked` | `PartitionErasures.finishAll` (`data-contracts/src/partition-erasures.ts`): a start deletes the partition of a confirmed erasure |
| `DropUnanswered` | `ScopedPersistenceLifecycle.confirmProfileExists`: the server names the profile, and the mark that got no answer goes |
| `Reload` | a tab reload or crash: memory is lost, storage stays |
| `EraseServerElsewhere` | erasure from another device or the data-subject API |
| `Start`, `End` | `PurchaseSession.start` and `end` (`purchases-core/src/session.ts`), `PushRegistration.register` and `unregister`, `AccountAnalytics.identify` and `reset` (`auth-native/src`) |
| `Prepare`, `Refuse` | the entitlement, the device token or the analytics client arrives, or the account session refuses the token |
| `Send`, `Finish`, `Drop` | `createCallQueue` (`async/src/call-queue.ts`): a call leaves, the service has done it, or its account no longer owns the service |
| `LateSignOut` | `AuthClient.signOut` or `clearSession` that the previous account asked for, and the late answer to `ClerkNativeClient.signOut` (`auth-native/src/clerk.ts`) |
| `ShowSubject`, `HideSubject` | the app sets the value of `sessionSubject`, or unsets it while the session changed or a renewed token waits for its confirmation |
| `BeginRequest`, `TakeToken`, `SendRequest` | `runFetch`, `decorateRequest` and `sendAttempt` (`api-runtime/src/fetch.ts`): `sessionSubject` read at the start, the token provider's answer, the request leaves |
| `RetryRequest` | a 503, a wait, and the same request again |
| `DenyRequest`, `RecoverRequest`, `ReplayRequest`, `FailRequest` | a 401, `onUnauthorized` runs and answers `retry-once`, the runtime replays once, or the caller gets the 401 |
| `ReplayRenewed` | the check after the 401 already has a renewed token of the same account, so the runtime replays with it and calls no hook |
| `AboutCurrent`, `Interrupted` | `RequestAccount.refusedSession` and the check after it in `handleUnauthorized` (`api-runtime/src/fetch.ts`) |
| `RefuseRequest` | the runtime rejects with `account_changed`, because of the subjects or of the tokens. After `served` only the answer is lost |
| `Another`, `AskTokens` | `RequestAccount.requireSame` and `requireSameForReplay` (`api-runtime/src/account.ts`) |

Fixed design: `handleProfileErased(subject)` erases only that subject's partition; api-runtime drops an
erasure signal when another account is signed in; adopt is bound to the generation
at recheck, so a switch in between aborts the push; a durable mark is `asked` before the server
call, `confirmed` after its receipt and gone after the local delete. Only `confirmed` blocks reopening the
partition and deletes it at a start. With `asked` nobody knows whether the server erased the profile, so
the partition opens, and the server refuses a push for an erased profile. `createAccountSession` refuses a
token, a deletion and a sign-out for an account that is no longer signed in.

Fixed design of the services: calls of one service run one at a time, the last account that started the
service owns it, and a call whose account no longer owns it is dropped. Current design: each call leaves
when it is ready, with the token of whoever is signed in, and calls finish in any order.

The services share only the session with each other and with the partitions. `ServiceSpec` therefore runs
without the partition actions, one service per config.

`BindRequests` is the option `sessionSubject`. The runtime sees only that value, `shown` in the model. It
stops a request when two set values differ, and an unset value means unknown. The value can lag behind the
session and still name the account before, until `HideSubject` or `ShowSubject`. A replay therefore always
compares the new token with the old one. Without a new token both values must be set and equal. Without the option every step goes on with
whoever is signed in.

`TokensDecide` is the rule after a first 401. The runtime asks for the current token and compares it with the
refused one. When they name the same account, or nobody is signed in, `onUnauthorized` runs, also while the
value is unset. When that token was renewed meanwhile, the runtime can replay with it at once. The model does
not count renewals, so both ways are open to a request. With `FALSE` the value alone decides: a token renewal unsets it, so the caller gets a 401 that a
refresh recovers. Every app in the model passes `onUnauthorized`. `RequestSpec` runs one request without the partitions and the services, since
requests share only the session.

The model assumes one thing of the token provider. The runtime asks it for the first token in the tick in
which the request starts. Unless the subjects name two accounts, the provider answers for the session it was
asked in or with none, as `NativeOidcClient` does. If it answered with the token of the next session, the runtime could
not tell. In every other case the provider may answer with the token of whoever is signed in. The model has
one 503 before and one after the replay. A network failure passes the same check before the send. Every token
in the model names its account. With opaque tokens the runtime has only the subjects, so a subject that lags
is outside the model. So are the hooks that end a session, `onProfileErased` and `onUnauthorizedExhausted`:
`api-runtime/src/account-hooks.test.ts` tests them.

The recheck in the model compares the token with the partition's subject on the client. The real recheck
also asks the server, whose fence would reject an erased subject's token, so the F-54 trace below shows
data leaving the device's control (the partition reopens and tries to sync) rather than the server
accepting it.

The deletion of an erased profile's partition while another one is open (`eraseUnselected`) is outside the
model. So is the press of a signed-out person that deletes a partition whose erasure got no answer. So is a refused token whose profile this process never
confirmed: `handleAccountErased` looks up the partition by its owner, see
[ErasedPartitionOwner](../ErasedPartitionOwner/README.md).

## Invariants

- `PushCarriesOwnToken`: every push from partition p carries subject(p)'s token (F-53).
- `EraseTouchesOnlyErased`: a `profile_erased` signal (F-38) and a start that finds a mark only delete
  partitions of erased subjects.
- `ConfirmedStaysClosed`: a partition whose erasure the server confirmed never opens again.
- `NoPushAfterErase`: no push for s after this device erased s on the server (F-54).
- `DeletionHitsOwnProfile`: the server erases the profile of the account that asked for it.
- `SignOutEndsOwnSession`: a sign-out, also the one after a deletion, ends only its own account's session.
- `CallCarriesOwnToken`: every entitlement read and push request carries its own account's token.
- `ServiceFollowsAccount`: once a service has nothing left to do, it acts for the account that started it
  last, or for nobody after that account ended it. Excluded is a push server that an unregister could not
  reach, because the session had already ended. It keeps the device until the next registration.
- `RequestCarriesOwnToken`: no request that started for one account carries another account's token.
- `RecoversOwnAccount`: no caller gets a first 401 while the current token is the one of the request's account.
- `RequestSettles`: every request that starts ends with an answer, a 401 or `account_changed`.

## Configs

| Config | Expect |
|---|---|
| `ClientAccountSwitch.cfg` | pass, the three invariants above and the deletion and sign-out ones |
| `ClientAccountSwitch_current.cfg` | violation of `EraseTouchesOnlyErased` (F-38) |
| `ClientAccountSwitch_adopt_current.cfg` | violation of `PushCarriesOwnToken` (F-53) |
| `ClientAccountSwitch_erasure_current.cfg` | violation of `NoPushAfterErase` (F-54) |
| `ClientAccountSwitch_deletion_current.cfg` | violation of `DeletionHitsOwnProfile` |
| `ClientAccountSwitch_{store,push,analytics}_fixed.cfg` | pass, the three service invariants |
| `ClientAccountSwitch_{store,push,analytics}_current.cfg` | violation of `ServiceFollowsAccount` |
| `ClientAccountSwitch_token_current.cfg` | violation of `CallCarriesOwnToken` |
| `ClientAccountSwitch_signout_current.cfg` | violation of `SignOutEndsOwnSession` |
| `ClientAccountSwitch_request_fixed.cfg` | pass, `BindRequests = TRUE`, `RequestCarriesOwnToken`, `RequestSettles` and `RecoversOwnAccount` |
| `ClientAccountSwitch_request_current.cfg` | violation of `RequestCarriesOwnToken`, `BindRequests = FALSE` |
| `ClientAccountSwitch_recovery_current.cfg` | violation of `RecoversOwnAccount`, `TokensDecide = FALSE` |

Subjects A and B, at most 3 session generations, and at most 3 open starts and calls of a service. The request configs have one request and at most 4 session generations.

## Counterexamples on today's code

F-38: A signs in. A's profile is erased on another device. A request with A's token goes out. B signs in
in another tab and tab 1 selects B's partition. The stale 401 `profile_erased` lands and
`handleProfileErased` deletes `lastSelectedPartition`, which is now B's.

F-53: A signs in, edits, and the recheck confirms A. Before `adopt` pushes, a sign-in in another tab
replaces the shared token. The push reads the token at send time and sends A's outbox with the other
session's token.

F-54: A starts erasing its own profile and the server erase succeeds. The tab reloads before the local
delete. The in-memory erased flag is gone, the session still names A, the partition reopens, and the outbox
is pushed again.

Store: A signs in and the store's `identify` for A starts. A signs out, and `reset` finishes first. Then
`identify` finishes and leaves the store on A. Push and analytics fail the same way.

Deletion: A asks to delete the profile. B signs in before the request reads its token. The server erases B.

Request: A's request gets a 401. B signs in while the runtime refreshes. The replay reads B's token and
writes A's body into B's account.

Recovery: A's request is on the way. Its token enters the renewal window, a renewal replaces it, and the app
unsets the subject. The request gets a 401. The caller gets that 401, although A is still signed in.

## Paired tests

- C-02 (fast-check `fc.commands` with `fc.scheduler` over `ScopedPersistenceLifecycle` and `InMemoryStorePool`).
  It also checks that a `handleProfileErased(subject)` that resolved left no data of `subject`.
- `auth-native/src/account-switch.property.test.ts` drives the real `createAccountSession`,
  `PurchaseSession`, `PushRegistration` and `AccountAnalytics` over services that answer in random order.
- `api-runtime/src/account-switch.property.test.ts` drives the real `createApiFetch` over a token provider
  and a server that answer in random order.

## Trace validation

C-02 writes `<BAUKIT_TRACE_DIR>/ClientAccountSwitch/c02_lifecycle-<run>.ndjson` through
`@baukit/trace-validation`, one file per fast-check run, and the `model-traces` gate step checks every
file against `ClientAccountSwitchTrace.tla` with `Design = "fixed"`. The test drives
`ScopedPersistenceLifecycle` alone, so each line is one lifecycle operation that settled, in the order the
lifecycle's queue ran them:

| Event | Emission point (in the test) | Action | Checked |
|---|---|---|---|
| `Deliver` | `selectSubject`, `clear` or a `handleSessionExpired` that started a transition settled | `Deliver` | `active` is the subject of the partition the operation published, or `none`. A `select` names its `subject` and publishes that partition or none. `clear` and `expire` have `subject` `none` and publish nothing |
| `Respond` | a `handleProfileErased(subject)` that started a transition settled | `Respond` | the request that drew the signal carried `subject`'s token and the server erased `subject` |
| `EraseLocalDelete` | `eraseActivePartition` resolved `true` | `EraseLocalDelete` | `subject` is the partition this tab's erasure started on |

Sign-ins, sign-outs, requests, server-side erasure and the start of this tab's erasure flow happen in
other tabs or on the server, so the trace spec fires them silently, and only when the next line needs
them. A `Deliver` that repeats the signed-out state the tab already shows, such as `clear()` with nobody
signed in, is a stuttering step.

The model's server refuses a subject it erased, so it can never sign in again. C-02 has no server and
selects any subject, so the trace ends before the first command that names an erased subject again. The
lines before it are a prefix of the run, and a prefix of a behavior is a behavior.

What the check catches: a lifecycle that reopens a subject after `handleProfileErased(subject)` (the
erased-profile block, `traces/erased_subject_reopens_rejected_at_3.ndjson`) and an erasure that deletes a
partition other than the one it started on (`traces/erase_deletes_other_partition_rejected_at_2.ndjson`).
Three more traces publish a partition that the operation did not ask for:
`select_publishes_other_partition_rejected_at_5.ndjson`, `clear_publishes_partition_rejected_at_4.ndjson` and
`expiry_publishes_partition_rejected_at_2.ndjson`.

What it accepts on purpose:

- A `select` with `active` `none`. Opening the partition may fail, or a later operation replaces the select, and
  the caller gets no partition in both cases.
- `clear` in place of `expire`. Both sign the tab out, and the model has one action for it.
- A missing or repeated `Deliver` line. The sign-ins between two lines happen in other tabs, so the lifecycle
  cannot say how many there were.

The account switch test writes `account_switch-<run>.ndjson` into the same directory.
`traces/account_switch_settled.ndjson` is one of its runs, with every event below:

| Event | Emission point (in the test) | Action | Checked |
|---|---|---|---|
| `SignedIn`, `SignedOut` | the sign-in client has a new session, or lost it | `SignIn`, `SignOut` | `SignedOut` names the account that asked, and its session is the one that ended |
| `ServiceStart`, `ServiceEnd` | the app starts or ends a service for an account | `Start`, `End` | the account is signed in, or had started the service |
| `ServiceCall` | a call arrives at the fake service | `Send` | its turn, its account and, for push, the account of its token |
| `ServiceDone` | the fake service has done the call | `Finish` | `user` is the account the service now acts for |
| `ProfileDeleted` | the fake server erased a profile | `EraseServerCall` | `token` is the account of the token and `subject` the account that asked |
| `Settled` | every wait is over | none | nothing is open, and each service acts for the named account |

`Prepare`, `Refuse` and `Drop` reach no service, so the trace spec fires them silently before a line about
the session or their own service. The traces `store_identifies_previous_account`,
`push_registers_with_other_token`, `push_unregister_overtakes_registration`,
`analytics_identifies_previous_account`, `deletion_hits_next_account` and
`late_sign_out_ends_next_session` show the behavior without the account session. The check rejects each at
the line in its name.

The request test in api-runtime writes `request_switch-<run>.ndjson` into the same directory:

| Event | Emission point (in the test) | Action | Checked |
|---|---|---|---|
| `SignedIn`, `SignedOut` | the device has a new session, or lost it | `SignIn`, `SignOut` | the account |
| `RequestStarted` | a caller calls the fetch function | `BeginRequest` | `subject` is signed in |
| `SubjectShown`, `SubjectHidden` | the device sets or unsets the value of `sessionSubject` | `ShowSubject`, `HideSubject` | `subject` is signed in; a session line changes nothing of the shown subject |
| `RequestSent` | the request arrives at the fake server | `SendRequest` | `token` is the account of its token, or `none`, and no other account is shown |
| `RequestServed`, `RequestDenied`, `RequestUnavailable` | the fake server answers 200, 401 or 503 | `ServeRequest`, `DenyRequest`, `RetryRequest` | the request was open |
| `RecoveryAsked` | the runtime calls `onUnauthorized` | `RecoverRequest` | the shown subject is what it was at the start, or the request's account or nobody is signed in |
| `RequestFailed`, `RequestRefused` | the caller got the 401, or `account_changed` | `FailRequest`, `RefuseRequest` | whether another account is shown or signed in; a first 401 fails only when nothing assigns it to the current session |

`TakeToken`, `ReplayRequest` and `ReplayRenewed` stay on the device, so the trace spec fires them silently before a line that
says how the request went on. `traces/request_switch_refused.ndjson` shows a retry, a replay while the
subject is unset, a 401 that runs no hook because of the current token, and three refused requests. The check rejects these traces at the
line in their name:

- `request_replayed_with_other_token`, `request_replayed_with_other_token_while_unset` and
  `request_replayed_with_other_token_while_stale`: the replay carries the next account's token.
- `request_retried_after_switch`: the retry leaves while another account is shown. It still carries its own
  account's token, so `RequestCarriesOwnToken` does not see a missing check before the send. The guard of
  `SendRequest` does, and only on a trace.
- `request_recovered_after_switch`: `onUnauthorized` runs although another account signed in.
- `request_lost_after_renewal`: the caller gets the 401 after a renewal of its own account's token.
