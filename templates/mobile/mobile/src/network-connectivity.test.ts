import type { NetworkState } from 'expo-network';

jest.mock('expo-network', () => ({
  getNetworkStateAsync: jest.fn(),
  addNetworkStateListener: jest.fn(),
}));

import { trackNetworkConnectivity } from './network-connectivity';

const OFFLINE: NetworkState = { isConnected: false, isInternetReachable: false };
const ONLINE: NetworkState = { isConnected: true, isInternetReachable: true };

function fakeNetwork(initial: NetworkState) {
  let listener: ((state: NetworkState) => void) | undefined;
  const remove = jest.fn();
  return {
    remove,
    emit: (state: NetworkState) => listener?.(state),
    module: {
      getNetworkStateAsync: () => Promise.resolve(initial),
      addNetworkStateListener: (next: (state: NetworkState) => void) => {
        listener = next;
        return { remove };
      },
    },
  };
}

test('a change from offline to online calls the reconnect callback once', async () => {
  const network = fakeNetwork(OFFLINE);
  const onReconnect = jest.fn();
  const connectivity = trackNetworkConnectivity(onReconnect, network.module);
  await Promise.resolve();

  expect(connectivity.isOffline()).toBe(true);
  network.emit(ONLINE);
  network.emit(ONLINE);

  expect(onReconnect).toHaveBeenCalledTimes(1);
  expect(connectivity.isOffline()).toBe(false);
});

test('isOffline follows the latest network state event', () => {
  const network = fakeNetwork(ONLINE);
  const onReconnect = jest.fn();
  const connectivity = trackNetworkConnectivity(onReconnect, network.module);

  network.emit({ isConnected: true, isInternetReachable: false });
  expect(connectivity.isOffline()).toBe(true);
  network.emit({ isConnected: true });
  expect(connectivity.isOffline()).toBe(false);
  expect(onReconnect).toHaveBeenCalledTimes(1);

  connectivity.dispose();
  expect(network.remove).toHaveBeenCalled();
});
