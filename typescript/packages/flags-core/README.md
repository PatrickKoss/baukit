# `@baukit/flags-core`

`@baukit/flags-core` reads typed feature flags in web and native clients. It mirrors the Rust
`baukit-flags` crate: every evaluation returns a value typed like the caller's default, and any
failure returns that default with reason `ERROR`.

## Server-bootstrapped values

The server evaluates the flags a page needs and renders them into the page. The client keeps them
in memory with `createFlagStore`, never in `localStorage`, `sessionStorage`, IndexedDB or caches,
so a flag value cannot outlive the session or leak between users on a shared device.

```tsx
import { createFlagStore } from '@baukit/flags-core';
import { FlagStoreProvider, useFlag } from '@baukit/flags-core/react';

const store = createFlagStore({ 'new-checkout': true });

function Checkout() {
  const newCheckout = useFlag('new-checkout', false);
  return newCheckout ? <NewCheckout /> : <OldCheckout />;
}

<FlagStoreProvider store={store}>
  <Checkout />
</FlagStoreProvider>;
```

`useFlag` returns the default when no provider is mounted, the flag is missing, or its value has
another type.

## OFREP refresh

`createOfrepProvider({ baseUrl, fetch })` evaluates flags over OFREP against `baseUrl`, usually the
product's own API, which forwards to flagd. Pass `createApiFetch` from `@baukit/api-runtime` so
each call carries the trace and request id. Its promises never reject: an unreachable server, a
timeout (500 ms by default) or a malformed answer resolves to the default with an error code.
`evaluateAll` returns every flag for `store.replace`, or `undefined` when the refresh failed, so the
store keeps its last values.

```ts
const provider = createOfrepProvider({ baseUrl: '/api/', fetch: createApiFetch(apiOptions) });
const values = await provider.evaluateAll({ targetingKey: userId });
if (values !== undefined) store.replace(values);
```

Responses go through guards from `@baukit/type-guards`; a value of the wrong type reads as
`TYPE_MISMATCH`.
