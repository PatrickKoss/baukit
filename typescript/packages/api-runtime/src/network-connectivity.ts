import { ignoreFailure } from '@baukit/async';

export interface DeviceNetworkState {
  readonly isConnected?: boolean;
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
  readonly isOffline: () => boolean;
  readonly dispose: () => void;
}

/** Matches `@baukit/sync-client/expo`: connected, and not known to lack internet access. */
function isUsableNetwork(state: DeviceNetworkState): boolean {
  return state.isConnected === true && state.isInternetReachable !== false;
}

/**
 * Follows the device network state, because `navigator.onLine` is undefined on React Native.
 * Calls `onReconnect` when the network goes from unusable to usable.
 */
export function trackNetworkConnectivity(
  network: DeviceNetwork,
  onReconnect: () => void,
): NetworkConnectivity {
  let usable: boolean | null = null;
  let receivedEvent = false;

  const apply = (state: DeviceNetworkState): void => {
    const next = isUsableNetwork(state);
    const reconnected = usable === false && next;
    usable = next;
    if (reconnected) onReconnect();
  };

  const readInitialState = async (): Promise<void> => {
    const state = await network.getNetworkStateAsync();
    if (!receivedEvent) apply(state);
  };
  void ignoreFailure(readInitialState(), 'network state events follow');
  const subscription = network.addNetworkStateListener((state) => {
    receivedEvent = true;
    apply(state);
  });

  return {
    isOffline: () => usable === false,
    dispose: () => {
      subscription.remove();
    },
  };
}
