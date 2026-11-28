import * as Network from 'expo-network';

type NetworkModule = Pick<typeof Network, 'getNetworkStateAsync' | 'addNetworkStateListener'>;

export interface NetworkConnectivity {
  readonly isOffline: () => boolean;
  readonly dispose: () => void;
}

/** Matches `@baukit/sync-client/expo`: connected, and not known to lack internet access. */
export function isUsableNetwork(state: Network.NetworkState): boolean {
  return state.isConnected === true && state.isInternetReachable !== false;
}

/**
 * Follows the device network state, because `navigator.onLine` is undefined on React Native.
 * Calls `onReconnect` when the network goes from unusable to usable.
 */
export function trackNetworkConnectivity(
  onReconnect: () => void,
  network: NetworkModule = Network,
): NetworkConnectivity {
  let usable: boolean | null = null;
  let receivedEvent = false;

  const apply = (state: Network.NetworkState): void => {
    const next = isUsableNetwork(state);
    const reconnected = usable === false && next;
    usable = next;
    if (reconnected) onReconnect();
  };

  void network
    .getNetworkStateAsync()
    .then((state) => {
      if (!receivedEvent) apply(state);
    })
    .catch(() => undefined);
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
