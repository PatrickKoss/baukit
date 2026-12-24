# Account session

A mobile app that signs one account out and another in can send late work of the first account with the
second account's token. The sign-in client always returns the token of whoever is signed in. The same
happens with services that keep a user of their own: the store, the push server and analytics.

`@baukit/auth-native/account` and `PurchaseSession` in `@baukit/purchases-core` bind this work to one
account. The change is optional, and no existing API breaks.

## Who needs it

Every app with sign-in that deletes profiles, sells through a store, registers for push or identifies
analytics users. An app that has its own version of these classes replaces it.

## Move an app

1. Create one `createAccountSession(authClient, session.subject)` per sign-in, and pass it to everything
   that works for that account. Build the account's API runtime with
   `tokenProvider: async () => (await account.accessToken()) ?? null`, and in
   `onProfileErased` call `account.clearSession({ reason: 'profile_erased', erased })` with
   `erased: { profileId: context.subject, account: context.refusedAccount }`.
2. Delete the profile with that runtime, and end with
   `account.clearSession({ reason: 'profile_erased', erased: { profileId } })` instead of
   `authClient.clearSession`. Bind the sign-out button with `account.signOut()`.
3. Replace calls of `flow.identify` and `flow.signOut` with one `PurchaseSession`. Call `start(backend)`
   after sign-in and `end(backend)` on sign-out, with one backend object per sign-in.
4. Replace the push registration with one `PushRegistration`. Call `unregister(account, api)` before
   `account.signOut()`, because the request needs the account's token.
5. Replace analytics `identify` and `reset` with one `AccountAnalytics`.
6. Treat `isAccountChanged(error)` as the end of the work, not as an error to show.

From the auth template, take `session()` in `mobile/src/sign-in/port.ts` and
`mobile/src/sign-in/browser-client.ts`, and the changed `mobile/src/delete-profile.ts` and
`mobile/src/auth.ts` with their tests.

## What stays open

When a session ends without `unregister`, for example after a rejected refresh, the push server keeps the
device on the old account until the next account registers on it.
