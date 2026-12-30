import { ApiUnavailableError, HttpError, NetworkError } from '@baukit/api-runtime';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { OidcError, type SecureStoragePort } from './index.js';
import {
  ServerProfileConfirmation,
  ServerProfileSession,
  type ConfirmedProfile,
  type ProfileRequest,
  type ServerProfileState,
} from './server-profile.js';

const KEY = 'app.server-profile-confirmation.v1';
const SAVED = { id: 'profile-1', subject: 'subject-1' };

function memoryStorage(): SecureStoragePort & { readonly values: Map<string, string> } {
  const values = new Map<string, string>();
  return {
    values,
    get: (key) => Promise.resolve(values.get(key) ?? null),
    set: (key, value) => {
      values.set(key, value);
      return Promise.resolve();
    },
    delete: (key) => {
      values.delete(key);
      return Promise.resolve();
    },
  };
}

function httpError(status: number): HttpError {
  return new HttpError(new Response(null, { status }), '');
}

const offline = new NetworkError('offline', 'request', undefined);

describe('ServerProfileConfirmation', () => {
  it('stores the profile ID and the subject only', async () => {
    const storage = memoryStorage();
    const confirmation = new ServerProfileConfirmation(storage, KEY);
    const profile = { ...SAVED, name: 'Ada', email: 'ada@example.test' };
    await confirmation.remember(profile);
    expect([...storage.values]).toEqual([[KEY, JSON.stringify(SAVED)]]);
  });

  it('never returns the profile of another subject', async () => {
    const confirmation = new ServerProfileConfirmation(memoryStorage(), KEY);
    await confirmation.remember(SAVED);
    expect(await confirmation.read('subject-1')).toEqual(SAVED);
    expect(await confirmation.read('subject-2')).toBeUndefined();
  });

  it.each(['', '{', '{"id":"","subject":"subject-1"}', '{"id":"profile-1"}', 'null'])(
    'treats the stored text %j as nothing',
    async (text) => {
      const storage = memoryStorage();
      storage.values.set(KEY, text);
      expect(await new ServerProfileConfirmation(storage, KEY).read('subject-1')).toBeUndefined();
    },
  );

  it('does not let a slow save undo an erase', async () => {
    const storage = memoryStorage();
    let finishSave: () => void = () => undefined;
    const slow: SecureStoragePort = {
      ...storage,
      set: async (key, value) => {
        await new Promise<void>((resolve) => {
          finishSave = resolve;
        });
        await storage.set(key, value);
      },
    };
    const confirmation = new ServerProfileConfirmation(slow, KEY);
    const saved = confirmation.remember(SAVED);
    await Promise.resolve();
    const erased = confirmation.erase();
    finishSave();
    await Promise.all([saved, erased]);
    expect(storage.values.size).toBe(0);
    expect(await confirmation.read('subject-1')).toBeUndefined();
  });

  it('erases after a save that failed', async () => {
    const storage = memoryStorage();
    storage.values.set(KEY, JSON.stringify(SAVED));
    const confirmation = new ServerProfileConfirmation(
      { ...storage, set: () => Promise.reject(new Error('locked')) },
      KEY,
    );
    await expect(confirmation.remember(SAVED)).rejects.toThrow('locked');
    await confirmation.erase();
    expect(storage.values.size).toBe(0);
  });
});

describe('ServerProfileSession', () => {
  interface Profile extends ConfirmedProfile {
    readonly name: string;
  }
  const answer: Profile = { ...SAVED, name: 'Ada' };
  const mismatch = new Error('another subject');

  async function start(options: { readonly saved?: ConfirmedProfile } = {}) {
    const storage = memoryStorage();
    const confirmation = new ServerProfileConfirmation(storage, KEY);
    if (options.saved !== undefined) await confirmation.remember(options.saved);
    const read = vi.fn<(request: ProfileRequest) => Promise<Profile>>();
    const states: ServerProfileState<Profile>[] = [];
    const confirmed = vi.fn();
    const open = () =>
      new ServerProfileSession<Profile>({
        subject: 'subject-1',
        read,
        confirmation,
        subjectMismatch: () => mismatch,
        onChange: (state) => states.push(state),
      });
    const settle = () => vi.advanceTimersByTimeAsync(0);
    return { storage, read, states, confirmed, open, settle };
  }

  beforeEach(() => {
    vi.useFakeTimers();
  });
  afterEach(() => {
    vi.useRealTimers();
  });

  it.each([
    { what: 'no network', cause: offline },
    { what: 'a cooldown', cause: new ApiUnavailableError('request', 0) },
    {
      what: 'a token that cannot be renewed now',
      cause: new OidcError('refresh_failed', { retryable: true }),
    },
    ...[429, 500, 502, 503, 504, 520].map((status) => ({
      what: `HTTP ${String(status)}`,
      cause: httpError(status),
    })),
  ])('opens the saved profile at once after $what and names no profile data', async ({ cause }) => {
    const { read, states, open, settle, confirmed } = await start({ saved: SAVED });
    read.mockRejectedValue(cause);
    const session = open();
    session.ask(confirmed);
    await settle();
    expect(states).toEqual([{ profileId: 'profile-1', error: cause }]);
    expect(confirmed).not.toHaveBeenCalled();
    session.stop();
  });

  it('passes the network hold for a press only, never for the reads that follow by timer', async () => {
    const { read, open, settle, confirmed } = await start({ saved: SAVED });
    read.mockRejectedValue(new ApiUnavailableError('request', 0));
    const session = open();
    session.ask(confirmed);
    await settle();
    session.ask(confirmed, { passNetworkHold: true });
    await vi.advanceTimersByTimeAsync(60_000);
    session.stop();

    const [automatic, pressed, ...timed] = read.mock.calls;
    expect([automatic, pressed]).toEqual([[{}], [{ passNetworkHold: true }]]);
    expect(timed.length).toBeGreaterThan(1);
    expect(timed.every(([request]) => request.passNetworkHold === undefined)).toBe(true);
  });

  it('opens the saved profile after 5 s without an answer and takes the late answer', async () => {
    const { read, states, open, confirmed } = await start({ saved: SAVED });
    let late: (profile: Profile) => void = () => undefined;
    read.mockReturnValue(
      new Promise((resolve) => {
        late = resolve;
      }),
    );
    open().ask(confirmed);
    await vi.advanceTimersByTimeAsync(4_999);
    expect(states).toEqual([]);
    await vi.advanceTimersByTimeAsync(1);
    expect(states).toEqual([{ profileId: 'profile-1' }]);
    const replaced = { ...answer, id: 'profile-2' };
    late(replaced);
    await vi.advanceTimersByTimeAsync(0);
    expect(states.at(-1)).toEqual({ profileId: 'profile-2', profile: replaced });
  });

  it('opens nothing for a subject this device never confirmed', async () => {
    const { read, states, open, settle, confirmed } = await start({
      saved: { id: 'profile-1', subject: 'subject-2' },
    });
    read.mockRejectedValue(offline);
    const session = open();
    session.ask(confirmed);
    await settle();
    expect(states).toEqual([{ error: offline }]);
    session.stop();
  });

  it.each([
    ['401', () => Promise.reject(httpError(401))],
    ['403', () => Promise.reject(httpError(403))],
    ['another subject', () => Promise.resolve({ ...answer, subject: 'subject-2' })],
  ])('closes an open profile and erases the entry after a late %s', async (_what, refuse) => {
    const { storage, read, states, open, settle, confirmed } = await start({ saved: SAVED });
    read.mockRejectedValueOnce(offline).mockImplementation(refuse);
    const session = open();
    session.ask(confirmed);
    await settle();
    expect(states.at(-1)?.profileId).toBe('profile-1');
    await vi.advanceTimersByTimeAsync(600_000);
    expect(states.at(-1)?.profileId).toBeUndefined();
    expect(states.at(-1)?.error).toBeInstanceOf(Error);
    expect(storage.values.size).toBe(0);
    expect(read).toHaveBeenCalledTimes(2);
    expect(confirmed).not.toHaveBeenCalled();
  });

  it.each([
    { what: 'an unreadable answer', cause: new TypeError('unexpected answer') },
    { what: 'HTTP 404', cause: httpError(404) },
    {
      what: 'a token that cannot be renewed any more',
      cause: new OidcError('refresh_failed', { retryable: false }),
    },
  ])('keeps an open profile and names the error after $what', async ({ cause }) => {
    const { storage, read, states, open, settle, confirmed } = await start();
    read.mockResolvedValueOnce(answer).mockRejectedValueOnce(cause).mockResolvedValue(answer);
    const session = open();
    session.ask(confirmed);
    await settle();
    session.ask(confirmed);
    await vi.advanceTimersByTimeAsync(600_000);
    expect(states.at(-1)).toEqual({ profileId: 'profile-1', profile: answer, error: cause });
    expect(read).toHaveBeenCalledTimes(2);
    expect(storage.values.size).toBe(1);

    session.ask(confirmed);
    await settle();
    expect(states.at(-1)).toEqual({ profileId: 'profile-1', profile: answer });
  });

  it('keeps a profile open that only this device remembers after a lasting error', async () => {
    const { read, states, open, settle, confirmed } = await start({ saved: SAVED });
    const lasting = httpError(404);
    read.mockRejectedValueOnce(offline).mockRejectedValue(lasting);
    open().ask(confirmed);
    await settle();
    await vi.advanceTimersByTimeAsync(600_000);
    expect(states.at(-1)).toEqual({ profileId: 'profile-1', error: lasting });
  });

  it('opens nothing after a lasting error without an open profile', async () => {
    const { read, states, open, confirmed } = await start({ saved: SAVED });
    const lasting = httpError(404);
    read.mockRejectedValue(lasting);
    open().ask(confirmed);
    await vi.advanceTimersByTimeAsync(600_000);
    expect(states).toEqual([{ error: lasting }]);
  });

  it('does not open the saved profile when the refusal comes while it is being read', async () => {
    const { read, states, open, confirmed } = await start({ saved: SAVED });
    let refuse: (cause: Error) => void = () => undefined;
    read.mockReturnValue(
      new Promise((_resolve, reject) => {
        refuse = reject;
      }),
    );
    open().ask(confirmed);
    vi.advanceTimersByTime(5_000);
    refuse(httpError(401));
    await vi.advanceTimersByTimeAsync(10_000);
    expect(states.every(({ profileId }) => profileId === undefined)).toBe(true);
  });

  it('keeps the profile open while it asks again for a new token', async () => {
    const { read, states, open, settle, confirmed } = await start();
    read.mockResolvedValueOnce(answer).mockRejectedValueOnce(offline).mockResolvedValue(answer);
    const session = open();
    session.ask(confirmed);
    await settle();
    session.ask(confirmed);
    await settle();
    expect(states).toEqual([
      { profileId: 'profile-1', profile: answer },
      { profileId: 'profile-1', profile: answer, error: offline },
    ]);
    session.dropError();
    expect(states.at(-1)).toEqual({ profileId: 'profile-1', profile: answer });
    session.stop();
  });

  it('says and saves nothing after it stopped', async () => {
    const { storage, read, states, open, settle, confirmed } = await start();
    read.mockResolvedValue(answer);
    const session = open();
    session.ask(confirmed);
    session.stop();
    await settle();
    await vi.advanceTimersByTimeAsync(60_000);
    expect(states).toEqual([]);
    expect(storage.values.size).toBe(0);
    expect(confirmed).not.toHaveBeenCalled();
  });
});
