import { trackNetworkConnectivity } from '@baukit/async';
import * as Network from 'expo-network';
import { AppState, Platform } from 'react-native';

import type { SyncSchedulerEnvironment, SyncSchedulerTimer } from './scheduler.js';
import { createOpaqueIntervalTimers } from './timer-handles.js';

export interface ExpoSyncTimers {
  setInterval(callback: () => void, milliseconds: number): SyncSchedulerTimer;
  clearInterval(handle: SyncSchedulerTimer): void;
}

export interface ExpoSyncEnvironmentOptions {
  /** Overrides global timers, primarily for deterministic scheduler tests. */
  timers?: ExpoSyncTimers;
}

const defaultTimers: ExpoSyncTimers = createOpaqueIntervalTimers({
  setInterval: (callback, milliseconds) => globalThis.setInterval(callback, milliseconds),
  clearInterval: (handle: ReturnType<typeof globalThis.setInterval>) => {
    globalThis.clearInterval(handle);
  },
});

function subscribeBrowserOnline(listener: () => void): () => void {
  if (typeof window === 'undefined') {
    return () => undefined;
  }
  window.addEventListener('online', listener);
  return () => {
    window.removeEventListener('online', listener);
  };
}

/** Creates the Expo runtime environment consumed by {@link SyncScheduler}. */
export function createExpoSyncEnvironment(
  options: ExpoSyncEnvironmentOptions = {},
): SyncSchedulerEnvironment {
  const timers = options.timers ?? defaultTimers;
  return {
    isActive: () => AppState.currentState === 'active',
    subscribeActive(listener) {
      const subscription = AppState.addEventListener('change', (state) => {
        listener(state === 'active');
      });
      return () => {
        subscription.remove();
      };
    },
    subscribeOnline(listener) {
      return Platform.OS === 'web'
        ? subscribeBrowserOnline(listener)
        : trackNetworkConnectivity(Network, listener).dispose;
    },
    setInterval(callback, milliseconds) {
      return timers.setInterval(callback, milliseconds);
    },
    clearInterval(handle) {
      timers.clearInterval(handle);
    },
  };
}
