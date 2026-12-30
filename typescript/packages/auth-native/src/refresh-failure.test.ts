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

function oidc(discovery: string, tokens: Response = new Response('{}')): NativeOidcClient {
  const answer = (url: string) =>
    url.endsWith('/openid-configuration') ? new Response(discovery) : tokens.clone();
  return new NativeOidcClient(config, environment(answer));
}

const workos = (answer: Response) =>
  createWorkOsNativeClient(
    config,
    environment(() => answer.clone()),
  );

const json = (value: object) => JSON.stringify(value);

it.each([
  ['WorkOS', workos(new Response('{}')), ['OidcError invalid_token_response']],
  ['WorkOS', workos(new Response(LOGIN_PAGE)), []],
  ['WorkOS', workos(new Response('{}', { status: 503 })), []],
  ['OIDC', oidc(json(DISCOVERY)), ['OidcError invalid_token_response']],
  ['OIDC', oidc(json(DISCOVERY), new Response(LOGIN_PAGE)), []],
  ['OIDC', oidc(json(DISCOVERY), new Response('{}', { status: 503 })), []],
  ['OIDC', oidc('{}'), ['OidcError invalid_discovery_document']],
  ['OIDC', oidc(LOGIN_PAGE), []],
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
