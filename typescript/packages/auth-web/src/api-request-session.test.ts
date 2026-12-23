import { createApiFetch } from '@baukit/api-runtime';
import { beforeEach, expect, it, vi } from 'vitest';

import { ClerkWebClient } from './clerk.js';
import { problem } from './test-support/browser-session.js';
import { LIFETIME_MS, setup, signIn } from './test-support/session-backend.js';
import { WorkOsWebClient } from './workos.js';

const UNAUTHORIZED = 401;

const sdk = vi.hoisted(() => ({
  user: null as { id: string } | null,
  getToken: (): Promise<string> => Promise.resolve('token-1'),
  report: undefined as ((state: { user: { id: string } | null }) => void) | undefined,
}));

vi.mock('@clerk/clerk-js', () => ({
  Clerk: class {
    loaded = true;
    get session() {
      return sdk.user && { getToken: () => sdk.getToken() };
    }
    get user() {
      return sdk.user;
    }
    addListener(listener: (state: { user: { id: string } | null }) => void) {
      sdk.report = listener;
    }
    load() {
      sdk.report?.({ user: sdk.user });
      return Promise.resolve();
    }
  },
}));
vi.mock('@workos-inc/authkit-js', () => ({
  createClient: () =>
    Promise.resolve({ getUser: () => sdk.user, getAccessToken: () => sdk.getToken() }),
  LoginRequiredError: class extends Error {},
  RefreshError: class extends Error {
    readonly isTransient: boolean;
    constructor(message: string, options: { readonly isTransient: boolean }) {
      super(message);
      this.isTransient = options.isTransient;
    }
  },
}));
import { RefreshError } from '@workos-inc/authkit-js';

beforeEach(() => {
  sdk.user = { id: 'user-1' };
  sdk.getToken = () => Promise.resolve('token-1');
});

interface TokenClient {
  accessToken(): Promise<string | undefined>;
}

/** A request that the server refuses. From then on `client` answers as `whenRefused` made it. */
function refusedRequest(client: TokenClient, whenRefused: () => void) {
  const sent: string[] = [];
  const fetch = createApiFetch({
    baseUrl: 'https://api.example.test',
    environment: 'test',
    tokenProvider: async () => (await client.accessToken()) ?? null,
    onUnauthorized: () => {
      whenRefused();
      return 'retry-once';
    },
    fetch: (input) => {
      sent.push(new Request(input).url);
      return Promise.resolve(new Response(null, { status: UNAUTHORIZED }));
    },
  });
  return { answer: fetch('/items'), sent };
}

const clerk = () =>
  new ClerkWebClient({ publishableKey: 'pk_test', redirectUri: 'https://app.example.test' });
const workOs = () =>
  new WorkOsWebClient({ clientId: 'client', redirectUri: 'https://app.example.test' });

it('gives the caller the 401 when Clerk signs the person out and rejects the token request', async () => {
  const client = clerk();
  const { answer, sent } = refusedRequest(client, () => {
    sdk.getToken = () => {
      sdk.user = null;
      return Promise.reject(new Error('signed out'));
    };
  });

  await expect(answer).rejects.toMatchObject({ name: 'HttpError', status: UNAUTHORIZED });
  expect(client.hasSession()).toBe(false);
  expect(sent).toHaveLength(1);
});

it('gives the caller the 401 when the browser session ends during a refresh that fails', async () => {
  const { browser, server } = setup();
  const client = await signIn(browser.tab());
  const { answer, sent } = refusedRequest(client, () => {
    browser.setNow(browser.now() + LIFETIME_MS + 1);
    server.refresh = () => {
      client.clearSession();
      return problem(503, 'idp_unavailable');
    };
  });

  await expect(answer).rejects.toMatchObject({ name: 'HttpError', status: UNAUTHORIZED });
  expect(client.hasSession()).toBe(false);
  expect(sent).toHaveLength(1);
});

it('gives the caller the 401 when WorkOS refuses the refresh', async () => {
  const client = workOs();
  const { answer } = refusedRequest(client, () => {
    sdk.getToken = () => Promise.reject(new RefreshError('refresh', { isTransient: false }));
  });

  await expect(answer).rejects.toMatchObject({ name: 'HttpError', status: UNAUTHORIZED });
  expect(client.hasSession()).toBe(false);
});

it.each([
  ['Clerk', clerk],
  ['WorkOS', workOs],
])('gives the caller a network failure when %s does not answer for the replay', async (_, open) => {
  const client = open();
  const { answer, sent } = refusedRequest(client, () => {
    sdk.getToken = () => Promise.reject(new TypeError('fetch failed'));
  });

  await expect(answer).rejects.toMatchObject({ name: 'NetworkError', aborted: false });
  expect(client.hasSession()).toBe(true);
  expect(sent).toHaveLength(1);
});

it('gives the caller a network failure when the session backend answers 503 for the replay', async () => {
  const { browser, server } = setup();
  const client = await signIn(browser.tab());
  const { answer, sent } = refusedRequest(client, () => {
    browser.setNow(browser.now() + LIFETIME_MS + 1);
    server.refresh = () => problem(503, 'idp_unavailable');
  });

  await expect(answer).rejects.toMatchObject({
    name: 'NetworkError',
    cause: { code: 'refresh_failed', retryable: true },
  });
  expect(client.hasSession()).toBe(true);
  expect(sent).toHaveLength(1);
});
