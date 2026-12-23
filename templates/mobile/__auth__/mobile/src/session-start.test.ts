import * as Network from 'expo-network';
import type { OidcSession } from '@baukit/auth-native';

import { startSession } from './session-start';
import { SessionUnconfirmedError, type SignInClient } from './sign-in/port';

jest.mock('expo-network', () => ({
  addNetworkStateListener: jest.fn(),
  getNetworkStateAsync: jest.fn(),
}));

const LONGEST_PAUSE_MS = 30_000;
const alice: OidcSession = {
  subject: 'alice',
  accessToken: 'token',
  issuedAt: 0,
  expiresAt: 300_000,
};
const removeNetworkListener = jest.fn();
let isConnected = false;
let networkListener: ((state: Network.NetworkState) => void) | undefined;

beforeEach(() => {
  jest.useFakeTimers();
  jest.spyOn(Math, 'random').mockReturnValue(1);
  isConnected = false;
  networkListener = undefined;
  removeNetworkListener.mockClear();
  jest
    .mocked(Network.getNetworkStateAsync)
    .mockImplementation(() => Promise.resolve({ isConnected }));
  jest.mocked(Network.addNetworkStateListener).mockImplementation((listener) => {
    networkListener = listener;
    return { remove: removeNetworkListener };
  });
});
afterEach(() => {
  jest.useRealTimers();
  jest.restoreAllMocks();
});

function setNetwork(connected: boolean): void {
  isConnected = connected;
  networkListener?.({ isConnected });
}

async function startOffline() {
  const events = {
    onReady: jest.fn(),
    onUnconfirmed: jest.fn(),
    onFailed: jest.fn(),
    onNextAccount: jest.fn(),
  };
  const initialize = jest.fn<Promise<OidcSession | undefined>, []>(() =>
    Promise.reject(new SessionUnconfirmedError()),
  );
  const listeners = new Set<(session: OidcSession | undefined) => void>();
  const nextAccountListeners = new Set<(restore: SignInClient['initialize']) => void>();
  const start = startSession(
    {
      initialize,
      subscribe: (listener) => {
        listeners.add(listener);
        return () => {
          listeners.delete(listener);
        };
      },
      subscribeNextAccount: (listener) => {
        nextAccountListeners.add(listener);
        return () => {
          nextAccountListeners.delete(listener);
        };
      },
    },
    events,
  );
  await jest.advanceTimersByTimeAsync(0);
  const publish = (session: OidcSession | undefined) => {
    for (const listener of listeners) listener(session);
  };
  const changeAccount = (restore: SignInClient['initialize']) => {
    publish(undefined);
    for (const listener of nextAccountListeners) listener(restore);
  };
  return { start, initialize, publish, changeAccount, ...events };
}

it('says that the session is unconfirmed, and neither signed in nor signed out', async () => {
  const { onReady, onUnconfirmed, onFailed } = await startOffline();

  expect(onUnconfirmed).toHaveBeenCalledTimes(1);
  expect(onReady).not.toHaveBeenCalled();
  expect(onFailed).not.toHaveBeenCalled();
});

it('restores the session by itself once the provider answers', async () => {
  const { initialize, onReady } = await startOffline();
  await jest.advanceTimersByTimeAsync(10 * LONGEST_PAUSE_MS);
  expect(onReady).not.toHaveBeenCalled();

  initialize.mockResolvedValue(alice);
  await jest.advanceTimersByTimeAsync(LONGEST_PAUSE_MS);

  expect(onReady.mock.calls).toEqual([[alice]]);
});

it('asks as soon as the network returns, and never again after the answer', async () => {
  const { initialize, onReady } = await startOffline();
  initialize.mockClear().mockResolvedValue(alice);

  setNetwork(true);
  await jest.advanceTimersByTimeAsync(0);
  expect(onReady.mock.calls).toEqual([[alice]]);

  await jest.advanceTimersByTimeAsync(10 * LONGEST_PAUSE_MS);
  expect(initialize).toHaveBeenCalledTimes(1);
  expect(removeNetworkListener).toHaveBeenCalledTimes(1);
});

it('asks on request, one question at a time', async () => {
  const { start, initialize, onReady } = await startOffline();
  let answer: (session: OidcSession) => void = () => undefined;
  initialize.mockClear().mockReturnValue(
    new Promise((resolve) => {
      answer = resolve;
    }),
  );

  start.retry();
  start.retry();
  answer(alice);
  await jest.advanceTimersByTimeAsync(0);

  expect(initialize).toHaveBeenCalledTimes(1);
  expect(onReady.mock.calls).toEqual([[alice]]);
});

it('ends signed out when the provider refuses the session', async () => {
  const { start, initialize, onReady } = await startOffline();
  initialize.mockResolvedValue(undefined);

  start.retry();
  await jest.advanceTimersByTimeAsync(0);

  expect(onReady.mock.calls).toEqual([[undefined]]);
});

it('reports a failure that no retry can repair', async () => {
  const { start, initialize, onFailed } = await startOffline();
  const cause = new Error('storage');
  initialize.mockClear().mockRejectedValue(cause);

  start.retry();
  await jest.advanceTimersByTimeAsync(10 * LONGEST_PAUSE_MS);

  expect(onFailed.mock.calls).toEqual([[cause]]);
  expect(initialize).toHaveBeenCalledTimes(1);
});

it('takes the account that another tab signs in', async () => {
  const { publish, onReady } = await startOffline();
  const bob = { ...alice, subject: 'bob' };

  publish(bob);

  expect(onReady.mock.calls).toEqual([[bob]]);
});

it('asks again when another tab signs the account out', async () => {
  const { publish, initialize, onReady } = await startOffline();
  initialize.mockResolvedValue(undefined);

  publish(undefined);
  await jest.advanceTimersByTimeAsync(0);

  expect(onReady.mock.calls).toEqual([[undefined]]);
});

it('stops asking when the app closes', async () => {
  const { start, initialize, onReady } = await startOffline();
  initialize.mockClear().mockResolvedValue(alice);

  start.stop();
  start.retry();
  setNetwork(true);
  await jest.advanceTimersByTimeAsync(10 * LONGEST_PAUSE_MS);

  expect(initialize).not.toHaveBeenCalled();
  expect(onReady).not.toHaveBeenCalled();
});

describe('when another tab changes the account', () => {
  const bob = { ...alice, subject: 'bob' };

  async function startAsAlice() {
    const app = await startOffline();
    app.initialize.mockResolvedValue(alice);
    app.start.retry();
    await jest.advanceTimersByTimeAsync(0);
    app.initialize.mockClear();
    app.onReady.mockClear();
    app.onUnconfirmed.mockClear();
    return app;
  }

  it('keeps asking for the next account during an outage', async () => {
    const { changeAccount, onNextAccount, onUnconfirmed, onReady } = await startAsAlice();
    const restore = jest.fn<Promise<OidcSession | undefined>, []>(() =>
      Promise.reject(new SessionUnconfirmedError()),
    );

    changeAccount(restore);
    await jest.advanceTimersByTimeAsync(0);

    expect(onNextAccount).toHaveBeenCalledTimes(1);
    expect(onUnconfirmed).toHaveBeenCalledTimes(1);
    expect(onReady).not.toHaveBeenCalled();
    restore.mockResolvedValue(bob);
    await jest.advanceTimersByTimeAsync(LONGEST_PAUSE_MS);
    expect(onReady.mock.calls).toEqual([[bob]]);
  });

  it('loads it at once while the account before is still unconfirmed', async () => {
    const { changeAccount, initialize, onReady } = await startOffline();
    initialize.mockClear();

    changeAccount(() => Promise.resolve(bob));
    await jest.advanceTimersByTimeAsync(10 * LONGEST_PAUSE_MS);

    expect(initialize).not.toHaveBeenCalled();
    expect(onReady.mock.calls).toEqual([[bob]]);
  });

  it('does nothing after the app closed', async () => {
    const { start, changeAccount, onNextAccount } = await startAsAlice();
    const restore = jest.fn(() => Promise.resolve(bob));

    start.stop();
    changeAccount(restore);

    expect(restore).not.toHaveBeenCalled();
    expect(onNextAccount).not.toHaveBeenCalled();
  });
});
