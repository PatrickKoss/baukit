import { afterEach, beforeEach, expect, test, vi } from 'vitest';

import { trackNetworkConnectivity, type DeviceNetworkState } from './index.js';

const REACHABILITY_HOLD_MS = 30_000;
const UNREACHABLE: DeviceNetworkState = { isConnected: true, isInternetReachable: false };
const OFFLINE: DeviceNetworkState = { isConnected: false, isInternetReachable: false };
const ONLINE: DeviceNetworkState = { isConnected: true, isInternetReachable: true };

beforeEach(() => {
  vi.useFakeTimers();
});

afterEach(() => {
  vi.useRealTimers();
});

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

test.each([
  { name: 'connected without internet', state: UNREACHABLE, offline: false },
  { name: 'an unknown connection', state: {}, offline: false },
  {
    name: 'an unknown connection without internet',
    state: { isInternetReachable: false },
    offline: false,
  },
  { name: 'no connection', state: { isConnected: false }, offline: true },
])('isOffline is $offline for $name', async ({ state, offline }) => {
  const initial = trackNetworkConnectivity(fakeNetwork(state).module, vi.fn());
  await Promise.resolve();
  expect(initial.isOffline()).toBe(offline);

  const network = fakeNetwork(ONLINE);
  const changed = trackNetworkConnectivity(network.module, vi.fn());
  network.emit(state);
  expect(changed.isOffline()).toBe(offline);
});

test.each([
  { name: 'a connection without internet', events: [OFFLINE, UNREACHABLE], calls: 1 },
  { name: 'an unknown state after offline', events: [OFFLINE, {}, ONLINE], calls: 1 },
  { name: 'off and on twice', events: [OFFLINE, ONLINE, OFFLINE, ONLINE], calls: 2 },
  { name: 'internet access on an open connection', events: [UNREACHABLE, ONLINE], calls: 1 },
  {
    name: 'internet access after an unknown value',
    events: [UNREACHABLE, { isConnected: true }, ONLINE],
    calls: 1,
  },
  {
    name: 'internet access right after the connection',
    events: [OFFLINE, UNREACHABLE, ONLINE],
    calls: 2,
  },
  { name: 'repeated events', events: [ONLINE, ONLINE, UNREACHABLE, UNREACHABLE], calls: 0 },
  { name: 'the first known state', events: [{}, ONLINE], calls: 0 },
])('calls onReconnect $calls times for $name', ({ events, calls }) => {
  const network = fakeNetwork(ONLINE);
  const onReconnect = vi.fn();
  trackNetworkConnectivity(network.module, onReconnect);

  events.forEach(network.emit);
  expect(onReconnect).toHaveBeenCalledTimes(calls);

  vi.advanceTimersByTime(REACHABILITY_HOLD_MS);
  expect(onReconnect).toHaveBeenCalledTimes(calls);
});

test('flapping internet access calls onReconnect at most once per 30 s and keeps the last one', () => {
  const network = fakeNetwork(ONLINE);
  const onReconnect = vi.fn();
  trackNetworkConnectivity(network.module, onReconnect);

  for (let flap = 0; flap < 20; flap += 1) {
    network.emit(UNREACHABLE);
    network.emit(ONLINE);
  }
  expect(onReconnect).toHaveBeenCalledTimes(1);

  vi.advanceTimersByTime(REACHABILITY_HOLD_MS);
  expect(onReconnect).toHaveBeenCalledTimes(2);

  network.emit(UNREACHABLE);
  network.emit(ONLINE);
  network.emit(UNREACHABLE);
  vi.advanceTimersByTime(REACHABILITY_HOLD_MS);
  expect(onReconnect).toHaveBeenCalledTimes(2);
});

test('a lost connection calls onReconnect at once while internet access is held', () => {
  const network = fakeNetwork(UNREACHABLE);
  const onReconnect = vi.fn();
  trackNetworkConnectivity(network.module, onReconnect);

  [UNREACHABLE, ONLINE, UNREACHABLE, ONLINE, OFFLINE, ONLINE].forEach(network.emit);
  expect(onReconnect).toHaveBeenCalledTimes(2);

  vi.advanceTimersByTime(REACHABILITY_HOLD_MS);
  expect(onReconnect).toHaveBeenCalledTimes(2);
});

test('dispose ends events, a pending first read and a held call', async () => {
  const network = fakeNetwork(OFFLINE);
  const onReconnect = vi.fn();
  const connectivity = trackNetworkConnectivity(network.module, onReconnect);
  [UNREACHABLE, ONLINE, UNREACHABLE, ONLINE].forEach(network.emit);
  expect(onReconnect).toHaveBeenCalledTimes(1);

  connectivity.dispose();
  network.emit(OFFLINE);
  network.emit(ONLINE);
  await Promise.resolve();
  vi.advanceTimersByTime(REACHABILITY_HOLD_MS);

  expect(network.remove).toHaveBeenCalledOnce();
  expect(onReconnect).toHaveBeenCalledTimes(1);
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
