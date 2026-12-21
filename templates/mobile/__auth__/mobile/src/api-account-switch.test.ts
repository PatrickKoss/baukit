import { MockFetch } from '@baukit/api-runtime';

const token = (account: string, issued: number) =>
  `header.${btoa(JSON.stringify({ sub: account, issued })).replace(/=+$/u, '')}.signature`;
const mockSession = { accessToken: '' };
const mockRefresh = jest.fn();
const mockRenewInWindow = jest.fn();
const mockClearSession = jest.fn();

jest.mock('./auth', () => ({
  authClient: {
    session: () => mockSession,
    accessToken: (options?: { readonly forceRefresh?: boolean }) => {
      if (options?.forceRefresh === true) mockRefresh();
      else mockRenewInWindow();
      return Promise.resolve(mockSession.accessToken);
    },
    clearSession: (options: unknown) => Promise.resolve(void mockClearSession(options)),
  },
}));

import { confirmApiSession } from './api-session';

const UNAUTHORIZED = 401;
const realFetch = globalThis.fetch;
let api: typeof import('./api');
let server: MockFetch;

function confirm(profileId: string) {
  confirmApiSession({ accessToken: mockSession.accessToken, profileId });
}

beforeAll(() => {
  globalThis.fetch = (input, init) => server.fetch(input, init);
  api = jest.requireActual<typeof import('./api')>('./api');
});
beforeEach(() => {
  server = new MockFetch();
  mockSession.accessToken = token('account-a', 1);
  mockClearSession.mockClear();
  mockRefresh.mockReset();
  mockRenewInWindow.mockReset();
  confirm('profile-a');
});
afterAll(() => {
  globalThis.fetch = realFetch;
});

const create = () => api.apiFetch('/items', { method: 'POST', body: '{}' });
const sentTokens = () => server.requests.map((request) => request.headers.get('authorization'));

it('repeats a write after a token refresh, before the profile is confirmed again', async () => {
  server.enqueue(new Response(null, { status: UNAUTHORIZED })).enqueueJson({});
  mockRefresh.mockImplementation(() => {
    mockSession.accessToken = token('account-a', 2);
  });

  await expect(create()).resolves.toHaveProperty('ok', true);
  expect(sentTokens()).toEqual([
    `Bearer ${token('account-a', 1)}`,
    `Bearer ${token('account-a', 2)}`,
  ]);
});

it('repeats a write with the token that was renewed before the 401 arrived', async () => {
  server
    .enqueue(() => {
      mockRenewInWindow.mockImplementationOnce(() => {
        mockSession.accessToken = token('account-a', 2);
      });
      return new Response(null, { status: UNAUTHORIZED });
    })
    .enqueueJson({});

  await expect(create()).resolves.toHaveProperty('ok', true);
  expect(sentTokens()).toEqual([
    `Bearer ${token('account-a', 1)}`,
    `Bearer ${token('account-a', 2)}`,
  ]);
  expect(mockRefresh).not.toHaveBeenCalled();
});

it('repeats no write after a switch, before the new profile is confirmed', async () => {
  server.enqueue(new Response(null, { status: UNAUTHORIZED })).enqueueJson({});
  mockRefresh.mockImplementation(() => {
    mockSession.accessToken = token('account-b', 1);
  });

  await expect(create()).rejects.toMatchObject({ code: 'account_changed' });
  expect(sentTokens()).toEqual([`Bearer ${token('account-a', 1)}`]);
});

it.each([
  ['renewed', token('account-a', 2), 1],
  ['replaced by the one of another account', token('account-b', 1), 0],
])('ends an erased session once when the token was %s meanwhile', async (_, next, times) => {
  const error = { code: 'profile_erased', message: 'erased', requestId: 'request', details: {} };
  server.enqueue(() => {
    mockRenewInWindow.mockImplementationOnce(() => {
      mockSession.accessToken = next;
    });
    return Response.json({ error }, { status: UNAUTHORIZED });
  });

  await expect(api.listItems()).rejects.toMatchObject({ code: 'profile_erased' });
  expect(mockClearSession).toHaveBeenCalledTimes(times);
  for (const [options] of mockClearSession.mock.calls) {
    expect(options).toMatchObject({ erased: { profileId: 'profile-a' } });
  }
});

it('keeps the session of a new profile when the answer for the erased one arrives late', async () => {
  const error = { code: 'profile_erased', message: 'erased', requestId: 'request', details: {} };
  server.enqueue(() => {
    mockSession.accessToken = token('account-a', 2);
    confirm('new-profile-of-the-same-sign-in');
    return Response.json({ error }, { status: UNAUTHORIZED });
  });

  await expect(api.listItems()).rejects.toMatchObject({ code: 'profile_erased' });
  expect(mockClearSession).not.toHaveBeenCalled();
});
