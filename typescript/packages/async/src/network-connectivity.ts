import { ignoreFailure } from './background.js';

/** The device network state, as `expo-network` reports it. A missing value is unknown. */
export interface DeviceNetworkState {
  readonly isConnected?: boolean;
  /**
   * Whether the system reached its own probe hosts on the internet. It says nothing about the app's
   * own server, so never hold back a request because of it.
   */
  readonly isInternetReachable?: boolean;
}

/** The part of `expo-network` the tracker uses. */
export interface DeviceNetwork {
  readonly getNetworkStateAsync: () => Promise<DeviceNetworkState>;
  readonly addNetworkStateListener: (listener: (state: DeviceNetworkState) => void) => {
    readonly remove: () => void;
  };
}

export interface NetworkConnectivity {
  /** True only while the device reports that it has no connection. */
  readonly isOffline: () => boolean;
  readonly dispose: () => void;
}

const REACHABILITY_HOLD_MS = 30_000;

interface HeldSignal {
  readonly raise: () => void;
  readonly withdraw: () => void;
  readonly dispose: () => void;
}

/** Calls `signal` at once, then holds further calls back and makes one of them when the hold ends. */
function holdRepeats(signal: () => void, holdMs: number): HeldSignal {
  let hold: ReturnType<typeof setTimeout> | undefined;
  let waiting = false;

  const raise = (): void => {
    if (hold !== undefined) {
      waiting = true;
      return;
    }
    waiting = false;
    hold = setTimeout(() => {
      hold = undefined;
      if (waiting) raise();
    }, holdMs);
    signal();
  };

  return {
    raise,
    withdraw: () => {
      waiting = false;
    },
    dispose: () => {
      clearTimeout(hold);
    },
  };
}

/**
 * Follows the device network state, because `navigator.onLine` is undefined on React Native.
 *
 * Only `isConnected: false` counts as offline. An unknown state, also before the first answer, is
 * not offline. `isInternetReachable` is false on Android whenever the system cannot reach its own
 * probe hosts, for example on a local network without internet, while the app's own server may
 * answer. It must not stop or delay a request.
 *
 * Calls `onReconnect` when an offline device is no longer offline, and when internet access comes
 * back on an open connection, for example after the login page of a hotel network. The second case
 * calls at most once per 30 seconds. A return within that time is reported at its end if internet
 * access is still there. A repeated state calls nothing.
 */
export function trackNetworkConnectivity(
  network: DeviceNetwork,
  onReconnect: () => void,
): NetworkConnectivity {
  let offline = false;
  let unreachable = false;
  let receivedEvent = false;
  let disposed = false;
  const internetAccess = holdRepeats(onReconnect, REACHABILITY_HOLD_MS);

  const apply = (state: DeviceNetworkState): void => {
    const wasOffline = offline;
    const wasUnreachable = unreachable;
    offline = state.isConnected === false;
    const reachable = state.isInternetReachable ?? !wasUnreachable;
    unreachable = !offline && !reachable;
    if (offline || unreachable) internetAccess.withdraw();
    if (offline) return;
    if (wasOffline) {
      onReconnect();
    } else if (wasUnreachable && !unreachable) {
      internetAccess.raise();
    }
  };

  const readInitialState = async (): Promise<void> => {
    const state = await network.getNetworkStateAsync();
    if (!receivedEvent && !disposed) apply(state);
  };
  void ignoreFailure(readInitialState(), 'network state events follow');
  const subscription = network.addNetworkStateListener((state) => {
    if (disposed) return;
    receivedEvent = true;
    apply(state);
  });

  return {
    isOffline: () => offline,
    dispose: () => {
      disposed = true;
      internetAccess.dispose();
      subscription.remove();
    },
  };
}
