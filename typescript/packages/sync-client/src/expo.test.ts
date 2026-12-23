import { beforeEach, describe, expect, it, vi } from 'vitest';

const runtime = vi.hoisted(() => ({
  appState: 'active',
  platform: 'ios',
  appStateListener: undefined as ((state: string) => void) | undefined,
  networkListener: undefined as
    ((state: { isConnected?: boolean; isInternetReachable?: boolean }) => void) | undefined,
  removeAppState: vi.fn(),
  removeNetwork: vi.fn(),
  getNetworkStateAsync: vi.fn(),
}));

vi.mock('react-native', () => ({
  AppState: {
    get currentState() {
      return runtime.appState;
    },
    addEventListener: vi.fn(
      (_event: string, listener: (state: string) => void): { remove(): void } => {
        runtime.appStateListener = listener;
        return { remove: runtime.removeAppState };
      },
    ),
  },
  Platform: {
    get OS() {
      return runtime.platform;
    },
  },
}));

vi.mock('expo-network', () => ({
  getNetworkStateAsync: runtime.getNetworkStateAsync,
  addNetworkStateListener: vi.fn(
    (
      listener: (state: { isConnected?: boolean; isInternetReachable?: boolean }) => void,
    ): { remove(): void } => {
      runtime.networkListener = listener;
      return { remove: runtime.removeNetwork };
    },
  ),
}));

import { createExpoSyncEnvironment } from './expo.js';
import { SyncScheduler } from './scheduler.js';
import { createExpoSyncEnvironment as createFromPackageExport } from '@baukit/sync-client/expo';

const OFFLINE = { isConnected: false, isInternetReachable: false };
const UNREACHABLE = { isConnected: true, isInternetReachable: false };
const ONLINE = { isConnected: true, isInternetReachable: true };

describe('createExpoSyncEnvironment', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    runtime.appState = 'active';
    runtime.platform = 'ios';
    runtime.appStateListener = undefined;
    runtime.networkListener = undefined;
    runtime.getNetworkStateAsync.mockResolvedValue({
      isConnected: true,
      isInternetReachable: true,
    });
  });

  it('resolves the built Expo package export', () => {
    expect(createFromPackageExport).toBeTypeOf('function');
  });

  it('maps AppState changes onto active state and removes the subscription', () => {
    const listener = vi.fn();
    const environment = createExpoSyncEnvironment();

    expect(environment.isActive()).toBe(true);
    const unsubscribe = environment.subscribeActive(listener);
    runtime.appStateListener?.('background');
    runtime.appStateListener?.('active');

    expect(listener.mock.calls).toEqual([[false], [true]]);
    unsubscribe();
    expect(runtime.removeAppState).toHaveBeenCalledOnce();
  });

  it.each([
    { name: 'a connection without internet', events: [OFFLINE, UNREACHABLE], calls: 1 },
    { name: 'an unknown state after offline', events: [OFFLINE, {}, ONLINE], calls: 1 },
    { name: 'off and on twice', events: [OFFLINE, ONLINE, OFFLINE, ONLINE], calls: 2 },
    { name: 'internet access on an open connection', events: [UNREACHABLE, ONLINE], calls: 1 },
    { name: 'repeated events', events: [ONLINE, ONLINE, UNREACHABLE, UNREACHABLE], calls: 0 },
    { name: 'the first known state', events: [{}, ONLINE], calls: 0 },
  ])('reports $calls native online signals for $name', ({ events, calls }) => {
    const listener = vi.fn();
    const unsubscribe = createExpoSyncEnvironment().subscribeOnline(listener);

    events.forEach((state) => runtime.networkListener?.(state));

    expect(listener).toHaveBeenCalledTimes(calls);
    unsubscribe();
    expect(runtime.removeNetwork).toHaveBeenCalledOnce();
  });

  it('compares the first native event with the state read at the start', async () => {
    runtime.getNetworkStateAsync.mockResolvedValue(OFFLINE);
    const listener = vi.fn();
    const unsubscribe = createExpoSyncEnvironment().subscribeOnline(listener);
    await Promise.resolve();

    runtime.networkListener?.(UNREACHABLE);
    runtime.networkListener?.(UNREACHABLE);

    expect(listener).toHaveBeenCalledOnce();
    unsubscribe();
  });

  it('starts one sync for a burst of flapping internet access', async () => {
    vi.useFakeTimers();
    const run = vi.fn(() => Promise.resolve());
    const scheduler = new SyncScheduler(run, createExpoSyncEnvironment(), { random: () => 0 });
    try {
      scheduler.start();
      await vi.advanceTimersByTimeAsync(0);
      expect(run).toHaveBeenCalledTimes(1);

      for (let flap = 0; flap < 10; flap += 1) {
        runtime.networkListener?.(UNREACHABLE);
        runtime.networkListener?.(ONLINE);
        await vi.advanceTimersByTimeAsync(1_000);
      }
      expect(run).toHaveBeenCalledTimes(2);

      await vi.advanceTimersByTimeAsync(30_000);
      expect(run).toHaveBeenCalledTimes(3);
    } finally {
      scheduler.stop();
      vi.useRealTimers();
    }
  });

  it('uses browser online events on Expo web', () => {
    runtime.platform = 'web';
    const addEventListener = vi.fn();
    const removeEventListener = vi.fn();
    const originalWindow = Object.getOwnPropertyDescriptor(globalThis, 'window');
    Object.defineProperty(globalThis, 'window', {
      configurable: true,
      value: { addEventListener, removeEventListener },
    });
    const listener = vi.fn();

    try {
      const unsubscribe = createExpoSyncEnvironment().subscribeOnline(listener);
      expect(addEventListener).toHaveBeenCalledWith('online', listener);
      unsubscribe();
      expect(removeEventListener).toHaveBeenCalledWith('online', listener);
    } finally {
      if (originalWindow) {
        Object.defineProperty(globalThis, 'window', originalWindow);
      } else {
        Reflect.deleteProperty(globalThis, 'window');
      }
    }
  });

  it('uses injected timers', () => {
    const handle = {};
    const timers = {
      setInterval: vi.fn(() => handle),
      clearInterval: vi.fn(),
    };
    const environment = createExpoSyncEnvironment({ timers });
    const callback = vi.fn();

    expect(environment.setInterval(callback, 1234)).toBe(handle);
    environment.clearInterval(handle);

    expect(timers.setInterval).toHaveBeenCalledWith(callback, 1234);
    expect(timers.clearInterval).toHaveBeenCalledWith(handle);
  });
});
