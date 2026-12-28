import { act, renderHook, waitFor } from '@testing-library/react-native';
import {
  ApiError,
  ApiUnavailableError,
  HttpError,
  MockFetch,
  NetworkError,
} from '@baukit/api-runtime';
import { PersistenceIdentityMismatchError } from '@baukit/data-contracts';

let mockSessionToken: string | undefined;
const mockStorage = new Map<string, string>();
jest.mock('./auth-storage', () => ({
  authStorage: {
    get: (key: string) => Promise.resolve(mockStorage.get(key) ?? null),
    set: (key: string, value: string) => Promise.resolve(void mockStorage.set(key, value)),
    delete: (key: string) => Promise.resolve(void mockStorage.delete(key)),
  },
}));
jest.mock('./api', () => ({ currentUser: jest.fn() }));
jest.mock('./auth', () => ({
  authClient: {
    session: () => (mockSessionToken === undefined ? undefined : { accessToken: mockSessionToken }),
  },
}));

import { currentUser, type CurrentUser } from './api';
import { apiSessionSubject } from './api-session';
import { createAuthenticatedApiRuntime } from './authenticated-api';
import { useServerProfile } from './server-profile';

const readProfile = jest.mocked(currentUser);

beforeEach(() => {
  mockStorage.clear();
});

it('waits for /me and returns a new profile ID for the same auth subject', async () => {
  let confirm: ((profile: CurrentUser) => void) | undefined;
  readProfile.mockReturnValueOnce(
    new Promise((resolve) => {
      confirm = resolve;
    }),
  );
  const { result, rerender } = await renderHook(
    ({
      token,
      subject,
    }: {
      readonly token: string | undefined;
      readonly subject: string | undefined;
    }) => useServerProfile(token, subject, true),
    { initialProps: { token: 'first-token', subject: 'same-subject' } },
  );
  expect(result.current.profile).toBeUndefined();
  await act(() => {
    confirm?.({ id: 'old-profile', subject: 'same-subject' });
  });
  expect(result.current.profile?.id).toBe('old-profile');

  await rerender({ token: undefined, subject: undefined });
  expect(result.current.profile).toBeUndefined();
  readProfile.mockResolvedValueOnce({ id: 'new-profile', subject: 'same-subject' });
  await rerender({ token: 'fresh-token', subject: 'same-subject' });
  await waitFor(() => {
    expect(result.current.profile?.id).toBe('new-profile');
  });
});

it.each([
  {
    what: 'profile',
    answer: () => Promise.resolve({ id: 'old-profile', subject: 'same-subject' }),
    shown: { profile: { id: 'old-profile', subject: 'same-subject' }, profileId: 'old-profile' },
  },
  {
    what: 'error',
    answer: () => Promise.reject(new HttpError(new Response(null, { status: 404 }), '')),
    shown: { error: expect.any(HttpError) as unknown },
  },
])('shows no old $what when the same account signs in again', async ({ answer, shown }) => {
  interface SignIn {
    readonly token: string | undefined;
    readonly subject: string | undefined;
  }
  const signedIn: SignIn = { token: 'first-token', subject: 'same-subject' };
  readProfile.mockImplementationOnce(answer);
  const { result, rerender } = await renderHook(
    ({ token, subject }: SignIn) => useServerProfile(token, subject, true),
    { initialProps: signedIn },
  );
  await waitFor(() => {
    expect(result.current).toMatchObject(shown);
  });

  await rerender({ token: undefined, subject: undefined });
  readProfile.mockReturnValueOnce(new Promise(() => undefined));
  await rerender({ token: 'fresh-token', subject: 'same-subject' });

  expect(result.current).toEqual({ retry: expect.any(Function) as unknown });
});

it('binds API requests to the confirmed profile until the session changes', async () => {
  mockSessionToken = 'token-a';
  readProfile.mockResolvedValueOnce({ id: 'profile-a', subject: 'account-a' });
  const { result } = await renderHook(() => useServerProfile('token-a', 'account-a', true));
  await waitFor(() => {
    expect(result.current.profile?.id).toBe('profile-a');
  });
  expect(apiSessionSubject()).toBe('profile-a');

  mockSessionToken = 'token-b';
  expect(apiSessionSubject()).toBeUndefined();
});

it('blocks a server response for a different auth subject', async () => {
  mockSessionToken = 'token';
  readProfile.mockResolvedValueOnce({ id: 'other-profile', subject: 'other-subject' });
  const { result } = await renderHook(() => useServerProfile('token', 'expected-subject', true));
  await waitFor(() => {
    expect(result.current.error).toBeInstanceOf(PersistenceIdentityMismatchError);
  });
  expect(apiSessionSubject()).toBeUndefined();
  expect(result.current.profile).toBeUndefined();
});

it.each([new Error('server unavailable'), 'unavailable'])(
  'reports a failed server confirmation: %s',
  async (cause) => {
    readProfile.mockRejectedValueOnce(cause);
    const { result } = await renderHook(() => useServerProfile('token', 'subject', true));
    await waitFor(() => {
      expect(result.current.error).toBeInstanceOf(Error);
    });
    expect(result.current.profile).toBeUndefined();
  },
);

it('ignores an old confirmation after switching accounts', async () => {
  let confirm: ((profile: CurrentUser) => void) | undefined;
  readProfile.mockReturnValueOnce(
    new Promise((resolve) => {
      confirm = resolve;
    }),
  );
  const { result, rerender } = await renderHook(
    ({ token, subject }: { readonly token: string; readonly subject: string }) =>
      useServerProfile(token, subject, true),
    { initialProps: { token: 'old-token', subject: 'old-subject' } },
  );
  readProfile.mockResolvedValueOnce({ id: 'new-profile', subject: 'new-subject' });
  await rerender({ token: 'new-token', subject: 'new-subject' });
  await act(() => {
    confirm?.({ id: 'old-profile', subject: 'old-subject' });
  });
  expect(result.current.profile?.id).toBe('new-profile');
});

it('ignores a failed confirmation after unmount', async () => {
  let reject: ((cause: Error) => void) | undefined;
  readProfile.mockReturnValueOnce(
    new Promise((_resolve, rejectPromise) => {
      reject = rejectPromise;
    }),
  );
  const { result, unmount } = await renderHook(() => useServerProfile('token', 'subject', true));
  await unmount();
  await act(() => {
    reject?.(new Error('late failure'));
  });
  expect(result.current.error).toBeUndefined();
});

describe('after a temporary failure', () => {
  const TEN_MINUTES_MS = 600_000;
  const offline = new NetworkError('offline', 'request', undefined);
  interface SignIn {
    readonly token: string | undefined;
    readonly subject: string | undefined;
  }

  async function renderProfile() {
    return renderHook(({ token, subject }: SignIn) => useServerProfile(token, subject, true), {
      initialProps: { token: 'token', subject: 'subject' },
    });
  }

  async function advance(milliseconds: number) {
    await act(() => jest.advanceTimersByTimeAsync(milliseconds));
  }

  beforeEach(() => {
    jest.useFakeTimers();
  });

  afterEach(() => {
    readProfile.mockReset();
    jest.restoreAllMocks();
    jest.useRealTimers();
  });

  it.each([
    offline,
    ...[429, 500, 502, 503, 504].map((status) => new HttpError(new Response(null, { status }), '')),
    new ApiError(
      { error: { code: 'unavailable', message: '', requestId: 'request', details: {} } },
      503,
    ),
  ])('reads the profile again and drops the error: %s', async (cause) => {
    readProfile.mockRejectedValueOnce(cause);
    readProfile.mockResolvedValueOnce({ id: 'profile', subject: 'subject' });
    const { result } = await renderProfile();
    expect(result.current.error).toBe(cause);

    await advance(TEN_MINUTES_MS);

    expect(result.current.profile?.id).toBe('profile');
    expect(result.current.error).toBeUndefined();
    expect(readProfile).toHaveBeenCalledTimes(2);
  });

  it.each([
    { random: 0, waits: [1_000, 2_000, 4_000, 8_000, 15_000, 15_000] },
    { random: 1, waits: [2_000, 4_000, 8_000, 16_000, 30_000, 30_000] },
  ])('waits longer after each failure, up to 30 s: $random', async ({ random, waits }) => {
    jest.spyOn(Math, 'random').mockReturnValue(random);
    const readAt: number[] = [];
    readProfile.mockImplementation(() => {
      readAt.push(Date.now());
      return Promise.reject(offline);
    });
    await renderProfile();

    await advance(TEN_MINUTES_MS);

    const measured = readAt.slice(1).map((time, index) => time - (readAt[index] ?? 0));
    expect(measured.slice(0, waits.length)).toEqual(waits);
    expect(new Set(measured.slice(waits.length))).toEqual(new Set(waits.slice(-1)));
  });

  it('does not read before the time the server named', async () => {
    readProfile.mockRejectedValue(new ApiUnavailableError('request', Date.now() + 90_000));
    await renderProfile();

    await advance(89_999);
    expect(readProfile).toHaveBeenCalledTimes(1);

    await advance(1);
    expect(readProfile).toHaveBeenCalledTimes(2);
  });

  it('stops on unmount', async () => {
    readProfile.mockRejectedValue(offline);
    const { unmount } = await renderProfile();

    await unmount();
    await advance(TEN_MINUTES_MS);

    expect(readProfile).toHaveBeenCalledTimes(1);
  });

  it('stops on sign-out', async () => {
    readProfile.mockRejectedValue(offline);
    const { rerender } = await renderProfile();

    await rerender({ token: undefined, subject: undefined });
    await advance(TEN_MINUTES_MS);

    expect(readProfile).toHaveBeenCalledTimes(1);
  });

  it('reads only once for another subject whose profile loads', async () => {
    readProfile.mockRejectedValueOnce(offline);
    readProfile.mockResolvedValue({ id: 'other-profile', subject: 'other' });
    const { result, rerender } = await renderProfile();

    await rerender({ token: 'other-token', subject: 'other' });
    await advance(TEN_MINUTES_MS);

    expect(result.current.profile?.id).toBe('other-profile');
    expect(readProfile).toHaveBeenCalledTimes(2);
  });

  it.each([401, 403, 404])('does not read again after HTTP %i', async (status) => {
    readProfile.mockRejectedValue(new HttpError(new Response(null, { status }), ''));
    await renderProfile();

    await advance(TEN_MINUTES_MS);

    expect(readProfile).toHaveBeenCalledTimes(1);
  });
});

describe('with a profile that the server confirmed earlier', () => {
  const offline = new NetworkError('offline', 'request', undefined);
  const refusal = (status: number) => new HttpError(new Response(null, { status }), '');
  const anna = { id: 'profile-a', subject: 'account-a' };
  interface SignIn {
    readonly token: string | undefined;
    readonly subject: string | undefined;
    readonly ready?: boolean;
  }

  async function start(signIn: SignIn) {
    return renderHook(
      ({ token, subject, ready = true }: SignIn) => useServerProfile(token, subject, ready),
      { initialProps: signIn },
    );
  }

  async function advance(milliseconds: number) {
    await act(() => jest.advanceTimersByTimeAsync(milliseconds));
  }

  beforeEach(async () => {
    jest.useFakeTimers();
    readProfile.mockReset().mockResolvedValue(anna);
    const { unmount } = await start({ token: 'first-token', subject: 'account-a' });
    await advance(0);
    await unmount();
  });

  afterEach(() => {
    readProfile.mockReset();
    jest.useRealTimers();
  });

  it.each([offline, ...[429, 500, 503].map(refusal)])(
    'opens it at once without a server, and says that nothing is known about it: %s',
    async (cause) => {
      readProfile.mockReset().mockRejectedValue(cause);
      const { result } = await start({ token: 'token', subject: 'account-a' });
      await advance(0);

      expect(result.current).toMatchObject({ profileId: 'profile-a', error: cause });
      expect(result.current.profile).toBeUndefined();
      expect(apiSessionSubject()).toBeUndefined();
    },
  );

  it('opens it 5 s after the start, however long the sign-in took', async () => {
    readProfile.mockReset().mockReturnValue(new Promise(() => undefined));
    const { result, rerender } = await start({
      token: undefined,
      subject: undefined,
      ready: false,
    });
    await advance(3_000);
    await rerender({ token: 'token', subject: 'account-a' });

    await advance(1_900);
    expect(result.current.profileId).toBeUndefined();
    await advance(200);
    expect(result.current.profileId).toBe('profile-a');
    expect(result.current.error).toBeUndefined();
  });

  it('stays open during a token refresh and binds the API to the new token', async () => {
    const { result, rerender } = await start({ token: 'token', subject: 'account-a' });
    await advance(0);
    expect(result.current.profile).toEqual(anna);

    readProfile.mockReset().mockReturnValue(new Promise(() => undefined));
    mockSessionToken = 'next-token';
    await rerender({ token: 'next-token', subject: 'account-a' });
    expect(result.current.profile).toEqual(anna);
    expect(apiSessionSubject()).toBeUndefined();

    readProfile.mockReset().mockResolvedValue(anna);
    mockSessionToken = 'last-token';
    await rerender({ token: 'last-token', subject: 'account-a' });
    await advance(0);
    expect(apiSessionSubject()).toBe('profile-a');
  });

  it('switches when the server names another profile for the same sign-in', async () => {
    readProfile.mockReset().mockRejectedValueOnce(offline);
    readProfile.mockResolvedValue({ id: 'profile-new', subject: 'account-a' });
    const { result } = await start({ token: 'token', subject: 'account-a' });
    await advance(0);
    expect(result.current.profileId).toBe('profile-a');

    await advance(2_000);
    expect(result.current.profileId).toBe('profile-new');
  });

  it.each([401, 403])('closes it on a late HTTP %i, also for the next start', async (status) => {
    readProfile.mockReset().mockRejectedValueOnce(offline).mockRejectedValue(refusal(status));
    const { result, unmount } = await start({ token: 'token', subject: 'account-a' });
    await advance(0);
    expect(result.current.profileId).toBe('profile-a');
    await advance(2_000);
    expect(result.current.profileId).toBeUndefined();
    expect(result.current.error).toBeInstanceOf(HttpError);
    await unmount();

    readProfile.mockReset().mockRejectedValue(offline);
    const next = await start({ token: 'token', subject: 'account-a' });
    await advance(10_000);
    expect(next.result.current.profileId).toBeUndefined();
  });

  it('keeps it when the server answers 401 and the token cannot be renewed', async () => {
    const server = new MockFetch();
    const api = createAuthenticatedApiRuntime({
      auth: {
        accessToken: (options) =>
          options?.forceRefresh === true
            ? Promise.reject(new Error('the sign-in service answered 503'))
            : Promise.resolve('token'),
        clearSession: () => undefined,
      },
      sessionSubject: () => 'profile-a',
      baseUrl: 'https://api.example.test',
      environment: 'test',
      fetch: server.fetch,
    });
    readProfile.mockReset().mockImplementation(async () => {
      server.enqueue(new Response(null, { status: 401 }));
      await api.fetch('/me');
      return anna;
    });
    const { result, unmount } = await start({ token: 'token', subject: 'account-a' });
    await advance(10_000);
    expect(server.requests.length).toBeGreaterThan(1);
    expect(result.current.profileId).toBe('profile-a');
    await unmount();

    readProfile.mockReset().mockRejectedValue(offline);
    const next = await start({ token: 'token', subject: 'account-a' });
    await advance(0);
    expect(next.result.current.profileId).toBe('profile-a');
  });

  it.each([
    { what: 'a sign-out', then: { token: undefined, subject: undefined } },
    { what: 'a switch', then: { token: 'token-b', subject: 'account-b' } },
  ])('does not open it for a sign-in after $what', async ({ then }) => {
    readProfile.mockReset().mockRejectedValue(offline);
    const { result, rerender } = await start({ token: 'token', subject: 'account-a' });
    await advance(0);
    expect(result.current.profileId).toBe('profile-a');

    await rerender(then);
    await advance(10_000);
    expect(result.current.profileId).toBeUndefined();
    await rerender({ token: 'token', subject: 'account-a' });
    await advance(10_000);
    expect(result.current.profileId).toBeUndefined();
  });

  it('keeps it while the sign-in is not restored yet', async () => {
    readProfile.mockReset().mockRejectedValue(offline);
    const { result, rerender } = await start({
      token: undefined,
      subject: undefined,
      ready: false,
    });
    await advance(0);
    await rerender({ token: 'token', subject: 'account-a' });
    await advance(0);
    expect(result.current.profileId).toBe('profile-a');
  });

  it('never opens it for another account', async () => {
    readProfile.mockReset().mockRejectedValue(offline);
    const { result } = await start({ token: 'token-b', subject: 'account-b' });
    await advance(10_000);
    expect(result.current.profileId).toBeUndefined();
  });
});
