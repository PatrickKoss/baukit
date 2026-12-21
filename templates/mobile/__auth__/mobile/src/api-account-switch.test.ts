import { MockFetch } from '@baukit/api-runtime';

const mockSession = { subject: 'account-a', accessToken: 'a.1' };
const mockRefresh = jest.fn();

jest.mock('./auth', () => ({
  authClient: {
    session: () => mockSession,
    accessToken: (options?: { readonly forceRefresh?: boolean }) => {
      if (options?.forceRefresh === true) mockRefresh();
      return Promise.resolve(mockSession.accessToken);
    },
    clearSession: () => Promise.resolve(),
  },
}));

import { setApiSessionSubject } from './api-session';

const UNAUTHORIZED = 401;
const realFetch = globalThis.fetch;
let api: typeof import('./api');
let server: MockFetch;

beforeAll(() => {
  globalThis.fetch = (input, init) => server.fetch(input, init);
  api = jest.requireActual<typeof import('./api')>('./api');
});
beforeEach(() => {
  server = new MockFetch().enqueue(new Response(null, { status: UNAUTHORIZED })).enqueueJson({});
  Object.assign(mockSession, { subject: 'account-a', accessToken: 'a.1' });
  setApiSessionSubject('profile-a');
});
afterAll(() => {
  globalThis.fetch = realFetch;
  setApiSessionSubject(undefined);
});

const create = () => api.apiFetch('/items', { method: 'POST', body: '{}' });
const sentTokens = () => server.requests.map((request) => request.headers.get('authorization'));

it('repeats a write after a token refresh, before the profile is confirmed again', async () => {
  mockRefresh.mockImplementation(() => {
    mockSession.accessToken = 'a.2';
    setApiSessionSubject(undefined);
  });

  await expect(create()).resolves.toHaveProperty('ok', true);
  expect(sentTokens()).toEqual(['Bearer a.1', 'Bearer a.2']);
});

it('repeats no write after a switch, before the new profile is confirmed', async () => {
  mockRefresh.mockImplementation(() => {
    Object.assign(mockSession, { subject: 'account-b', accessToken: 'b.1' });
  });

  await expect(create()).rejects.toMatchObject({ code: 'account_changed' });
  expect(sentTokens()).toEqual(['Bearer a.1']);
});
