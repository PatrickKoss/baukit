# M-15 ErasedPartitionOwner

One account uses one device. The server erases its profile, and a later sign-in gets a new one. After an app
restart no profile is confirmed, so a refused token can name only the account. The registry then decides which
partition of that account belongs to the erased profile.

## What maps to what

| Model | Code (`typescript/packages/data-contracts/src/partition-owner.ts` unless named) |
|---|---|
| `owner` | the `owner` of a registry entry: digest of issuer and subject, `iat`, token id and session id |
| `TakeConfirm` | `recordPartitionUse`: an answer to an older token never replaces a newer confirmation |
| `TakeRefusal` | `recordOwnerErasure` with an unknown profile |
| `Matches` | `isErased` and `isOtherSession` |
| `Renew` | the identity provider issues another token of a session, with the same `sid` |
| `IsFenced` | `REJECTED_SESSION_SQL` in `rust/crates/baukit-erasure/src/postgres/mod.rs`: a sign-in that is not newer than the erasure is refused |

A step marks and erases at once. A crash between the two is covered by the `erasing` flag and its tests. Other
accounts are left out, because an entry with another owner digest never matches.

## Invariants

- `KeepsLiveProfile`: no refused token erases the partition of the profile that exists on the server.
- `ErasesAfterRestart`: a refused token that is newer than the confirmation and of the same session erases the
  partition.

## Configs

| Config | Expect |
|---|---|
| `ErasedPartitionOwner.cfg` | pass: an old session renews its token after a newer sign-in, and tokens name their session |
| `ErasedPartitionOwner_unnamed_session_fixed.cfg` | pass: tokens name no session, and an old session cannot renew after a newer sign-in |
| `ErasedPartitionOwner_unnamed_renewal_current.cfg` | violation of `KeepsLiveProfile`: tokens name no session and an old session renews |
| `ErasedPartitionOwner_no_time_current.cfg` | violation of `KeepsLiveProfile`: every partition of the account is erased, whatever the token |

Each config has two sign-ins, four tokens and three seconds.

## Trace validation

`typescript/packages/data-contracts/src/partition-owner-trace.property.test.ts` plays the server and the identity
provider of the model. It hands their answers to `ScopedPersistenceLifecycle` in random order and starts the app
again before each one, so no profile is known. With `BAUKIT_TRACE_DIR` set, each run writes
`ErasedPartitionOwner/partition_owner-<n>.ndjson`, and `ErasedPartitionOwnerTrace.tla` checks it with the constants
of `ErasedPartitionOwner.cfg` and room for 64 seconds, sessions and tokens. Nothing is silent.

| Event | `args` | `state` |
|---|---|---|
| `TakeConfirm` | `profile`, `token` | `owners`: the token the registry holds for each profile, 0 without a partition |
| `TakeRefusal` | `token` | `owners` |
| `SignIn`, `Renew`, `Tick`, `Ask`, `EraseOnServer` | steps of the test's server | `tokens`, `now` or `live` |

Only the first two run production code. Golden traces in `traces/`:

| File | Expect | Shows |
|---|---|---|
| `older_answers_come_late.ndjson` | accepted | a late confirmation opens the partition of an erased profile again, and only a refusal of the newer token erases it |
| `older_confirm_replaces_newer_rejected_at_9.ndjson` | rejected at 9 | `recordPartitionUse` without the comparison of `tokenIssuedAt` |
| `other_session_erases_partition_rejected_at_10.ndjson` | rejected at 10 | `isErased` without the comparison of sessions |

## The case that stays open

In `ErasedPartitionOwner_unnamed_renewal_current.cfg` session 1 confirms a profile, the server erases it, and
session 2 confirms the new profile. Session 1 renews its token in a later second, and the server refuses it.
The token is newer than the confirmation, so the new profile's partition is erased. An identity provider that
puts no `sid` in the token and lets an old session renew after a newer sign-in allows this. Such a product
passes no `account` to `useSessionPersistence`. The partition then stays until
`purgeSignedOutPartitions` removes it.

The model has one clock. A provider clock ahead of the database clock could let one token through on both sides of
an erasure, which is outside it.
