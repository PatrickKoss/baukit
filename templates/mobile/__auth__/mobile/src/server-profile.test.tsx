import { act, renderHook, waitFor } from '@testing-library/react-native';
import { ApiError, ApiUnavailableError, HttpError, NetworkError } from '@baukit/api-runtime';
import { PersistenceIdentityMismatchError } from '@baukit/data-contracts';

let mockSessionToken: string | undefined;
jest.mock('./api', () => ({ currentUser: jest.fn() }));
jest.mock('./auth', () => ({
  authClient: {
    session: () => (mockSessionToken === undefined ? undefined : { accessToken: mockSessionToken }),
  },
}));

import { currentUser, type CurrentUser } from './api';
import { apiSessionSubject } from './api-session';
import { useServerProfile } from './server-profile';

const readProfile = jest.mocked(currentUser);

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
    }) => useServerProfile(token, subject),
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

it('binds API requests to the confirmed profile until the session changes', async () => {
  mockSessionToken = 'token-a';
  readProfile.mockResolvedValueOnce({ id: 'profile-a', subject: 'account-a' });
  const { result } = await renderHook(() => useServerProfile('token-a', 'account-a'));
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
  const { result } = await renderHook(() => useServerProfile('token', 'expected-subject'));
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
    const { result } = await renderHook(() => useServerProfile('token', 'subject'));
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
      useServerProfile(token, subject),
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
  const { result, unmount } = await renderHook(() => useServerProfile('token', 'subject'));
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
    return renderHook(({ token, subject }: SignIn) => useServerProfile(token, subject), {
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
    ...[429, 502, 503, 504].map((status) => new HttpError(new Response(null, { status }), '')),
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

  it.each([401, 500])('does not read again after HTTP %i', async (status) => {
    readProfile.mockRejectedValue(new HttpError(new Response(null, { status }), ''));
    await renderProfile();

    await advance(TEN_MINUTES_MS);

    expect(readProfile).toHaveBeenCalledTimes(1);
  });
});
