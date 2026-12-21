import { MockFetch } from '@baukit/api-runtime';

const token = (account: string, issued: number) =>
  `header.${btoa(JSON.stringify({ sub: account, issued })).replace(/=+$/u, '')}.signature`;
const mockSession = { accessToken: '' };
const mockRefresh = jest.fn();
const mockClearSession = jest.fn();

jest.mock('./auth', () => ({
  authClient: {
    accessToken: (options?: { readonly forceRefresh?: boolean }) => {
      if (options?.forceRefresh === true) mockRefresh();
      return Promise.resolve(mockSession.accessToken);
    },
    clearSession: (options: unknown) => Promise.resolve(void mockClearSession(options)),
  },
}));

import { setApiSessionSubject } from './api-session';

const UNAUTHORIZED = 401;
const realFetch = globalThis.fetch;
let api: typeof import('./api');
let server: MockFetch;

/** A new token unsets the profile until `/me` confirms it again. */
function renewWith(accessToken: string) {
  mockSession.accessToken = accessToken;
  setApiSessionSubject(undefined);
}

beforeAll(() => {
  globalThis.fetch = (input, init) => server.fetch(input, init);
  api = jest.requireActual<typeof import('./api')>('./api');
});
beforeEach(() => {
  server = new MockFetch();
  mockSession.accessToken = token('account-a', 1);
  mockClearSession.mockClear();
  setApiSessionSubject('profile-a');
});
afterAll(() => {
  globalThis.fetch = realFetch;
  setApiSessionSubject(undefined);
});

const create = () => api.apiFetch('/items', { method: 'POST', body: '{}' });
const sentTokens = () => server.requests.map((request) => request.headers.get('authorization'));

it('repeats a write after a token refresh, before the profile is confirmed again', async () => {
  server.enqueue(new Response(null, { status: UNAUTHORIZED })).enqueueJson({});
  mockRefresh.mockImplementation(() => {
    renewWith(token('account-a', 2));
  });

  await expect(create()).resolves.toHaveProperty('ok', true);
  expect(sentTokens()).toEqual([
    `Bearer ${token('account-a', 1)}`,
    `Bearer ${token('account-a', 2)}`,
  ]);
});

it('repeats no write after a switch, before the new profile is confirmed', async () => {
  server.enqueue(new Response(null, { status: UNAUTHORIZED })).enqueueJson({});
  mockRefresh.mockImplementation(() => {
    renewWith(token('account-b', 1));
  });

  await expect(create()).rejects.toMatchObject({ code: 'account_changed' });
  expect(sentTokens()).toEqual([`Bearer ${token('account-a', 1)}`]);
});

it('keeps the session of a new profile when the answer for the erased one arrives late', async () => {
  const error = { code: 'profile_erased', message: 'erased', requestId: 'request', details: {} };
  server.enqueue(() => {
    setApiSessionSubject('new-profile-of-the-same-sign-in');
    return Response.json({ error }, { status: UNAUTHORIZED });
  });

  await expect(api.listItems()).rejects.toMatchObject({ code: 'profile_erased' });
  expect(mockClearSession).not.toHaveBeenCalled();
});
