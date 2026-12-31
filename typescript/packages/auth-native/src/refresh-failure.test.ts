import { expect, it, vi } from 'vitest';
import { NativeOidcClient, type NativeOidcEnvironment, type OidcSession } from './index.js';
import { createWorkOsNativeClient } from './workos.js';

const ISSUER = 'https://identity.example.test';
const DISCOVERY = {
  issuer: ISSUER,
  authorization_endpoint: `${ISSUER}/authorize`,
  token_endpoint: `${ISSUER}/token`,
  userinfo_endpoint: `${ISSUER}/userinfo`,
};
const LOGIN_PAGE = '<html>Sign in</html>';

const expired: OidcSession = {
  subject: 'user_123',
  accessToken: 'token_old',
  refreshToken: 'refresh_old',
  issuedAt: 0,
  expiresAt: 300_000,
};

function environment(answer: (url: string) => Response): NativeOidcEnvironment {
  const values = new Map([['app.session', JSON.stringify(expired)]]);
  return {
    fetch: (url) => Promise.resolve(answer(url)),
    now: () => 400_000,
    browser: { authorize: vi.fn(), endSession: () => Promise.resolve(true) },
    storage: {
      get: (key) => Promise.resolve(values.get(key) ?? null),
      set: (key, value) => Promise.resolve(void values.set(key, value)),
      delete: (key) => Promise.resolve(void values.delete(key)),
    },
  };
}

const config = {
  issuer: ISSUER,
  clientId: 'client_app',
  redirectUri: 'app://oauth',
  storageKeyPrefix: 'app',
};

function oidc(discovery: Response, tokens: Response = new Response('{}')): NativeOidcClient {
  const answer = (url: string) =>
    (url.endsWith('/openid-configuration') ? discovery : tokens).clone();
  return new NativeOidcClient(config, environment(answer));
}

const workos = (answer: Response) =>
  createWorkOsNativeClient(
    config,
    environment(() => answer.clone()),
  );

const refusal = (status: number) => new Response('{"error":"secret"}', { status });

const json = (value: object) => new Response(JSON.stringify(value));

it.each([
  ['WorkOS', workos(new Response('{}')), ['OidcError invalid_token_response']],
  ['WorkOS', workos(new Response(LOGIN_PAGE)), []],
  ['WorkOS', workos(new Response('{}', { status: 503 })), []],
  ['OIDC', oidc(json(DISCOVERY)), ['OidcError invalid_token_response']],
  ['OIDC', oidc(json(DISCOVERY), new Response(LOGIN_PAGE)), []],
  ['OIDC', oidc(json(DISCOVERY), new Response('{}', { status: 503 })), []],
  ['OIDC', oidc(json({})), ['OidcError invalid_discovery_document']],
  ['OIDC', oidc(new Response(LOGIN_PAGE)), []],
  ['WorkOS', workos(refusal(403)), ['OidcError refresh_failed 403']],
  ['WorkOS', workos(new Response(LOGIN_PAGE, { status: 403 })), []],
  ['OIDC', oidc(json(DISCOVERY), refusal(404)), ['OidcError refresh_failed 404']],
  ['OIDC', oidc(json(DISCOVERY), new Response(LOGIN_PAGE, { status: 403 })), []],
  ['OIDC', oidc(refusal(404)), ['OidcError discovery_failed 404']],
  ['OIDC', oidc(new Response(LOGIN_PAGE, { status: 403 })), []],
  [
    'OIDC',
    oidc(json({ ...DISCOVERY, issuer: 'https://other.example.test' })),
    ['OidcError issuer_mismatch'],
  ],
])(
  '%s keeps the session after a failed refresh and tells only of a fault, case %#',
  async (_provider, client, told) => {
    const failure = vi.fn<(cause: Error) => void>();
    client.subscribeFailure(failure);
    const refresh = () => client.accessToken({ forceRefresh: true });
    const refused = { code: 'refresh_failed', retryable: true };
    await expect(refresh()).rejects.toMatchObject(refused);
    await expect(refresh()).rejects.toMatchObject(refused);
    expect(client.session()?.refreshToken).toBe('refresh_old');
    expect(failure.mock.calls.map(([cause]) => cause.name)).toEqual(told);
  },
);

it.each([
  ['a wrong issuer', refusal(404), refusal(500), ['OidcError discovery_failed 404']],
  ['a firewall', new Response(LOGIN_PAGE, { status: 403 }), refusal(500), []],
  ['a refused client', json(DISCOVERY), refusal(403), ['OidcError token_exchange_failed 403']],
  ['a used code', json(DISCOVERY), refusal(400), []],
])('tells about a sign-in that %s stops', async (_what, discovery, tokens, told) => {
  const client = new NativeOidcClient(config, {
    ...environment((url) => (url.endsWith('/openid-configuration') ? discovery : tokens).clone()),
    now: () => 0,
    browser: {
      authorize: () =>
        Promise.resolve({
          type: 'success',
          code: 'code',
          state: 's',
          expectedState: 's',
          codeVerifier: 'v',
        }),
      endSession: () => Promise.resolve(true),
    },
  });
  const failure = vi.fn<(cause: Error) => void>();
  client.subscribeFailure(failure);
  await expect(client.signIn()).rejects.toMatchObject({ name: 'OidcError' });
  await expect(client.signIn()).rejects.toMatchObject({ name: 'OidcError' });
  expect(failure.mock.calls.map(([cause]) => cause.name)).toEqual(told);
});
