# Local data retention

This generated product uses **retain** as its logout policy. Logout unmounts user-scoped work, closes SQLite, resets in-memory state and analytics identity, then keeps the partition for the same server profile to reopen later. When the sign-out fails and the account is still signed in, the partition stays open, the app shows an error and the person can sign out again.

The partition key is `CurrentUser.id` from `/me`, not the identity provider's subject. A product that keeps the identity account after erasure can admit the same subject after fresh authentication. Its new profile has a new ID, so even a device that missed the erasure opens a fresh database without restoring old data or an old outbox. The app opens SQLite only for a profile that the server confirmed, now or at an earlier start, and rejects a `/me` response for another auth subject. Identity-scoped preference records also use the server profile ID, and `erasePartition` in `src/local-data.ts` deletes them together with the partition.

The profile-to-database registry is versioned and stored in Expo SecureStore, outside the domain database. A corrupt registry blocks initialization; it never falls back to a shared database. Database filenames contain a SHA-256 digest, not the profile ID. Expo Crypto supplies SHA-256 because React Native does not expose Web Crypto by default.
{% if context.pwa and not context.web %}
The web build stores each partition and the preferences in an IndexedDB database through Dexie. The registry, the erasure marker and the idempotency key of a deletion are in localStorage. None of them holds a token, and `src/auth-storage.ts` refuses the browser. `src/partition-storage.web.ts`, `src/record-store.web.ts` and `src/device-storage.web.ts` replace the native files of the same name. When one tab deletes a partition, Dexie closes the connection of the other tabs, so an open tab does not hold up the deletion.
{% endif %}
When local data does not open or cannot be deleted, `src/local-data-failure.ts` sends a crash report with the reason and the names and codes of the errors. It leaves out their messages, because those can hold the profile ID or the name of the database.

## Start without the server

`src/server-profile.ts` keeps the ID and the auth subject of the last confirmed profile in the secure store. A signed-in person who starts the app without network gets their local data from it. The same happens at once when the server answers 429 or a 5xx, and after 5 seconds when it does not answer. The app keeps asking `/me` meanwhile.

- A profile that comes from the device has `profileId` and no `profile`. Treat every field of the profile as unknown then. Do not read a missing field as "no", and do not write it over cached data.
- A 401 or 403 from `/me` closes the local data and erases the entry, also when it comes late. A sign-out, another account, an account deletion and an expired session erase it too.
- When the server names another profile for the same subject, the app switches to it.
- An account that was revoked keeps its local data on a device that reaches neither the server nor the sign-in provider. It loses access with the first answer.
- The web build saves no profile, because `src/auth-storage.ts` refuses the browser. When nobody can confirm the remembered account, at the start or after another tab signed in another account, `useAuth()` has `sessionUnavailable` and no session, and the sign-in screen offers a retry. `src/session-start.ts` asks again by itself. Only an answer of the provider opens local data or ends the account.

## Checks and cleanup

Before sync adoption or pushing an outbox, compare the server profile ID with the partition's key through `recheckServerSubjectBeforeSyncAdoption`. The helper calls that key `subject`; pass the profile ID on both sides.

A `session-expired` event with reason `profile_erased` closes and deletes the active database, removes its registry entry, and blocks local data. Other expiry reasons only close and block. `ScopedPersistenceLifecycle.handleProfileErased(subject)` finds the partition of `subject` also after token clearing closed storage, while it is still opening, and after a restart. It serializes erasure with other transitions and blocks with reason `profile-erased`. The `cleanup` field is `pending` while queued or running, `complete` after erasure or when this device has no partition of the profile, and `failed` if closing or erasing fails, the registry cannot be read, or no erase hook is configured. Only `cleanup === 'failed'` warrants a cleanup-failure alert. Failed cleanup preserves the registry entry and puts the cause in `error`; otherwise `error` holds a sign-in reminder. Selecting the erased profile again preserves the cleanup outcome and error.

The event names the profile and the account of the refused request, and only their database is deleted. After an app restart the profile may not be confirmed yet. The registry then finds the database by the account that confirmed it. Without an owner, such as for an account that was erased before the app recorded owners, the database stays. Leave `account` out of `useSessionPersistence` when a profile can have several linked logins, a login can move to another profile, or old sessions can renew tokens that have no `sid`.

A refusal can also arrive after its account signed out or the next one signed in. `onOtherProfileErased` in `src/api.ts` then reports the profile to `otherErasures` in `src/erased-profiles.ts`, and `src/local-data.ts` deletes its database. The session and the open database stay. With opaque access tokens nothing names the account, so the database stays too. A report about the open database waits in the registry. Its data goes when the database closes or at the next start.

A device that never receives `profile_erased` keeps the old database on disk. It cannot reopen it under the new profile ID. To remove it, add a `countUnsentChanges` hook to the lifecycle in `src/local-data.ts` and call `purgeSignedOutPartitions({ unusedForMs })` with an age you choose. The generated lifecycle has no such hook, because only the product knows its outbox and drafts. Until you add it, the purge keeps every partition. `listSignedOutPartitions` and `deleteSignedOutPartition` let a person delete one account's data, and refuse to drop unsent changes without `discardUnsentChanges: true`. `LocalDataRetention` names logout policies; it does not implement cleanup.

A sync keeps pulled rows that this app version cannot store in the same database, see `applyPulledRows` in `@baukit/data-contracts`. They are personal data and go with the database. Do not count them in `countUnsentChanges`.

If logout changes to `delete`, close first, delete the database and active registry entry, and report deletion failures. For `quarantine`, keep the partition out of normal mounting until an explicit recovery or deletion flow exists. Add product tests for the selected policy.

`src/erasure-marker.ts` records a pending profile erasure before the server call. If the app dies after the server erase but before the local wipe, the lifecycle finishes the wipe on the next start, whoever signs in or nobody. It wipes unsent changes too, because the person deleted the account. A crash after the marker but before the server call has the same effect on this device, while the account still exists on the server. Pass `profileId` to `deleteProfile` so the marker is set.

`src/consent.ts` keeps an analytics refusal that the server does not have yet on the device, under the profile ID, until it is sent or the profile is erased. A refusal made before the profile is confirmed has no profile ID. It survives sign-out, and the next confirmed profile on this device gets it.

`src/suite-connection.ts` keeps the record of a started suite connection in SecureStore, or in the session storage of the tab in the web build, under the profile ID. Pass `suiteConnectionStorage(profileId)` to `createSuiteRuntime` as `storage`. A sign-out keeps the record, and it reads as none after 10 minutes. The lifecycle's `erase` hook deletes it with the erased account.

{% if context.backend %}The page `/settings/permissions` keeps nothing on the device. The lists and the secret of a new API token are only in memory. A token that the person copied is in the clipboard of the device until something replaces it. The page `/settings/activity` keeps nothing either. Its entries, its filters and the text of its search field are only in memory, and the text never leaves the device.

{% endif %}`src/kept-route.ts` keeps the route that waits for the sign-in in the secure store, because Android can end the app while the browser is open. This is the route of an opened link or the `returnTo` of the sign-in screen. The entry holds the route and the time, never the query or the fragment of the link. The app stores no route that `ROUTE_STORAGE` in `src/routes.ts` marks as `memory`. There is one entry, and the app ignores it after 30 minutes. The app deletes it when the route opens, on sign-out, when another account follows and when the user leaves the sign-in for another screen. A link that someone tapped while nobody was signed in opens for the person who signs in next, as it does without a restart.
