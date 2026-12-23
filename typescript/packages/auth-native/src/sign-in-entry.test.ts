import { expect, it } from 'vitest';

import {
  NativeOidcClient,
  type AuthorizationRequest,
  type AuthorizationResult,
  type NativeOidcEnvironment,
} from './index.js';

const issuer = 'https://identity.example.test/tenant';

function makeClient(result: AuthorizationResult) {
  const requests: AuthorizationRequest[] = [];
  const values = new Map<string, string>();
  const environment: NativeOidcEnvironment = {
    fetch: () =>
      Promise.resolve(
        Response.json({
          issuer,
          authorization_endpoint: 'https://login.example.test/oauth/authorize',
          token_endpoint: 'https://login.example.test/oauth/token',
          userinfo_endpoint: 'https://login.example.test/oauth/userinfo',
        }),
      ),
    storage: {
      get: (key) => Promise.resolve(values.get(key) ?? null),
      set: (key, value) => Promise.resolve(void values.set(key, value)),
      delete: (key) => Promise.resolve(void values.delete(key)),
    },
    browser: {
      authorize: (request) => {
        requests.push(request);
        return Promise.resolve(result);
      },
      endSession: () => Promise.resolve(true),
    },
    now: () => 1_000,
  };
  const client = new NativeOidcClient(
    { issuer, clientId: 'product-mobile', redirectUri: 'product://oauth' },
    environment,
  );
  return { client, requests };
}

it.each([
  { entry: undefined, prompt: undefined },
  { entry: 'login' as const, prompt: undefined },
  { entry: 'register' as const, prompt: 'create' },
])('opens the provider form for entry $entry with prompt $prompt', async ({ entry, prompt }) => {
  const { client, requests } = makeClient({ type: 'cancel' });

  await client.signIn(entry === undefined ? {} : { entry });

  expect(requests.at(-1)?.prompt).toBe(prompt);
});

it.each([
  { sent: 'already_signed_in' as const, reason: 'already_signed_in' },
  { sent: 'access_denied' as const, reason: 'access_denied' },
  { sent: 'other' as const, reason: 'other' },
  { sent: undefined, reason: 'other' },
])('rejects a refused sign-in of reason $sent with $reason', async ({ sent, reason }) => {
  const { client } = makeClient({
    type: 'error',
    ...(sent === undefined ? {} : { reason: sent }),
  });

  await expect(client.signIn()).rejects.toMatchObject({ code: 'authorization_failed', reason });
});
