# M-15 ErasedPartitionOwner

One account uses one device. The server erases its profile, and a later sign-in gets a new one. After an app
restart no profile is confirmed, so a refused token can name only the account. The registry then decides which
partition of that account belongs to the erased profile. A refused token that names the open profile waits in the
registry until the partition closes or the app starts again.

## What maps to what

| Model | Code (`typescript/packages/data-contracts/src/partition-owner.ts` unless named) |
|---|---|
| `owner` | the `owner` of a registry entry: digest of issuer and subject, `iat`, token id and session id |
| `mine`, `WithMissed` | `PartitionRegistry.confirmed` and `confirmMissed`: the tokens that the running app confirmed profiles with |
| `TakeConfirmElsewhere` | `recordPartitionUse` of a second tab |
| `TakeConfirm` | `recordPartitionUse`: an answer to an older token never replaces a newer confirmation |
| `TakeRefusal` | `recordOwnerErasure` with an unknown profile |
| `refused` | the `refused` field of a registry entry |
| `TakeNamedRefusal` | `recordRefusal`: `handleAccountErased` with the ID of the open profile |
| `Restart` | the app ends without closing the partition and forgets `mine` |
| `EndBeforeRefusal` | `recordOwnerReport`: `handleAccountErased` stores the report at the call, and the app ends before the running transition does |
| `Close`, `Judge`, `Due` | `recordClosedRefusals` at every transition, and `recordPartitionUse` for the partition that opens |
| `Matches` | `isErased`, `isOtherSession` and `isOwnConfirmation` |
| `Renew` | the identity provider issues another token of a session, with the same `sid` |
| `RefuseRenewal` | `refresh` of `baukit-auth` after an erasure answers `profile_erased` from `baukit_auth_erased_sessions`, and `SessionRecord.erasedProfile` of `@baukit/auth-web` names the last token of the browser |
| `IsFenced` | `REJECTED_SESSION_SQL` in `rust/crates/baukit-erasure/src/postgres/mod.rs`: a sign-in that is not newer than the erasure is refused |

A second tab confirms only while no report waits. Its other steps are those of the first.

`handleProfileErased` names no token, so it is left out. It writes the `erasing` flag at the call, and
`erasure-cut-off.test.ts` ends the app after that.

A step marks and erases at once. A crash between the two is covered by the `erasing` flag and its tests. Other
accounts are left out, because an entry with another owner digest never matches.

## Invariants

- `KeepsLiveProfile`: no refused token erases the partition of the profile that exists on the server.
- `ErasesAfterRestart`: a refused token that is newer than the confirmation and of the same session erases the
  partition. So does the confirming token, and a token of the same second that the running app confirmed the
  profile with.

- `ErasesReportedProfile`: no partition outlives a close or a start while a report holds that is not older than its
  confirmation.
- `KeepsNewerConfirmation`: a waiting report never erases a partition that a newer token confirmed.

`reported` is what the device was told. No code reads it. It differs from `refused` only when the report is not stored.

## Configs

| Config | Expect |
|---|---|
| `ErasedPartitionOwner.cfg` | pass: an old session renews its token after a newer sign-in, and tokens name their session |
| `ErasedPartitionOwner_unnamed_session_fixed.cfg` | pass: tokens name no session, and an old session cannot renew after a newer sign-in |
| `ErasedPartitionOwner_unnamed_renewal_current.cfg` | violation of `KeepsLiveProfile`: tokens name no session and an old session renews |
| `ErasedPartitionOwner_no_time_current.cfg` | violation of `KeepsLiveProfile`: every partition of the account is erased, whatever the token |
| `ErasedPartitionOwner_memory_report_current.cfg` | violation of `ErasesReportedProfile`: the report is only in memory and the app ends |
| `ErasedPartitionOwner_queued_report_current.cfg` | violation of `ErasesReportedProfile`: the report waits for the running transition, and the app ends first |
| `ErasedPartitionOwner_unnamed_erasure_current.cfg` | violation of `ErasesAfterRestart`: the refused renewal says only that the session ended, so the app sees a sign-out |
| `ErasedPartitionOwner_older_memory_current.cfg` | violation of `ErasesAfterRestart`: the app's memory replaces a confirmation of the same second that another tab stored |

Each config has two sign-ins, four tokens and three seconds.

## Trace validation

`typescript/packages/data-contracts/src/partition-owner-trace.property.test.ts` plays the server and the identity
provider of the model. It hands their answers to `ScopedPersistenceLifecycle` in random order. An open partition
ends the app before the next answer, so no profile is known, except for a refusal of the session that opened it.
After a close the app goes on and remembers its confirmations. A second tab confirms profiles too. With `BAUKIT_TRACE_DIR` set, each run writes
`ErasedPartitionOwner/partition_owner-<n>.ndjson`, and `ErasedPartitionOwnerTrace.tla` checks it with the constants
of `ErasedPartitionOwner.cfg` and room for 64 seconds, sessions and tokens. Nothing is silent.

| Event | `args` | `state` |
|---|---|---|
| `TakeConfirm` | `profile`, `token` | `owners` and `refused`: the tokens the registry holds for each profile, 0 without one |
| `TakeConfirmElsewhere` | `profile`, `token` | `owners`, `refused` |
| `TakeRefusal`, `EndBeforeRefusal`, `TakeNamedRefusal` | `token` | `owners`, `refused` |
| `Close`, `Restart` | none | `owners`, `refused` |
| `SignIn`, `Renew`, `Tick`, `Ask`, `EraseOnServer` | steps of the test's server | `tokens`, `now` or `live` |

Of these only `Restart` and the steps of the test's server run no production code. Golden traces in `traces/`:

| File | Expect | Shows |
|---|---|---|
| `older_answers_come_late.ndjson` | accepted | a late confirmation opens the partition of an erased profile again, and only a refusal of the newer token erases it |
| `older_confirm_replaces_newer_rejected_at_10.ndjson` | rejected at 10 | `recordPartitionUse` without the comparison of `tokenIssuedAt` |
| `other_session_erases_partition_rejected_at_11.ndjson` | rejected at 11 | `isErased` without the comparison of sessions |
| `report_survives_restart.ndjson` | accepted | the app ends after the report, and the next start erases the partition |
| `report_lost_at_restart_rejected_at_9.ndjson` | rejected at 9 | a report that is only in memory |
| `newer_confirm_takes_report_back.ndjson` | accepted | a newer token confirms the profile after the report, and the partition stays |
| `second_tab_confirms_in_same_second.ndjson` | accepted | two tabs confirm the profile in one second, and the refusal of the last token erases it |
| `memory_replaces_second_tab_rejected_at_9.ndjson` | rejected at 9 | `confirmMissed` without the comparison of `tokenIssuedAt` |
| `report_survives_cut_off_transition.ndjson` | accepted | the app ends while a transition runs, and the next start erases the partition |
| `report_waits_for_transition_rejected_at_8.ndjson` | rejected at 8 | a report that is stored only after the running transition |
| `report_erases_newer_confirm_rejected_at_11.ndjson` | rejected at 11 | a waiting report without the comparison of `tokenIssuedAt` |

A refused renewal has no event. The registry sees only the refusal of the last token that follows it.

## The case that stays open

In `ErasedPartitionOwner_unnamed_renewal_current.cfg` session 1 confirms a profile, the server erases it, and
session 2 confirms the new profile. Session 1 renews its token in a later second, and the server refuses it.
The token is newer than the confirmation, so the new profile's partition is erased. An identity provider that
puts no `sid` in the token and lets an old session renew after a newer sign-in allows this. Such a product
passes no `account` to `useSessionPersistence`. The partition then stays until
`purgeSignedOutPartitions` removes it.

The model has one clock. A provider clock ahead of the database clock could let one token through on both sides of
an erasure, which is outside it.
