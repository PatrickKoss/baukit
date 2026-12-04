import { expect, test, vi } from 'vitest';

import { trackNetworkConnectivity, type DeviceNetworkState } from './index.js';

const OFFLINE: DeviceNetworkState = { isConnected: false, isInternetReachable: false };
const ONLINE: DeviceNetworkState = { isConnected: true, isInternetReachable: true };

function fakeNetwork(initial: DeviceNetworkState) {
  let listener: ((state: DeviceNetworkState) => void) | undefined;
  const remove = vi.fn();
  return {
    remove,
    emit: (state: DeviceNetworkState) => listener?.(state),
    module: {
      getNetworkStateAsync: () => Promise.resolve(initial),
      addNetworkStateListener: (next: (state: DeviceNetworkState) => void) => {
        listener = next;
        return { remove };
      },
    },
  };
}

test('a change from offline to online calls the reconnect callback once', async () => {
  const network = fakeNetwork(OFFLINE);
  const onReconnect = vi.fn();
  const connectivity = trackNetworkConnectivity(network.module, onReconnect);
  await Promise.resolve();

  expect(connectivity.isOffline()).toBe(true);
  network.emit(ONLINE);
  network.emit(ONLINE);

  expect(onReconnect).toHaveBeenCalledTimes(1);
  expect(connectivity.isOffline()).toBe(false);
});

test('isOffline follows the latest network state event', () => {
  const network = fakeNetwork(ONLINE);
  const onReconnect = vi.fn();
  const connectivity = trackNetworkConnectivity(network.module, onReconnect);

  network.emit({ isConnected: true, isInternetReachable: false });
  expect(connectivity.isOffline()).toBe(true);
  network.emit({ isConnected: true });
  expect(connectivity.isOffline()).toBe(false);
  expect(onReconnect).toHaveBeenCalledTimes(1);

  connectivity.dispose();
  expect(network.remove).toHaveBeenCalled();
});

test('waits for an event when the first read fails', async () => {
  const network = fakeNetwork(ONLINE);
  const connectivity = trackNetworkConnectivity(
    { ...network.module, getNetworkStateAsync: () => Promise.reject(new Error('no radio')) },
    vi.fn(),
  );
  await Promise.resolve();

  expect(connectivity.isOffline()).toBe(false);
  network.emit(OFFLINE);
  expect(connectivity.isOffline()).toBe(true);
});
