import { expect, test } from 'vitest';

import { OriginCooldown, trackNetworkConnectivity, type DeviceNetworkState } from './index.js';

const ORIGIN = 'https://api.example.com';
const OFFLINE: DeviceNetworkState = { isConnected: false, isInternetReachable: false };
const UNREACHABLE: DeviceNetworkState = { isConnected: true, isInternetReachable: false };
const ONLINE: DeviceNetworkState = { isConnected: true, isInternetReachable: true };

function trackedCooldown() {
  let emit: (state: DeviceNetworkState) => void = () => undefined;
  const connectivity = trackNetworkConnectivity(
    {
      getNetworkStateAsync: () => new Promise(() => undefined),
      addNetworkStateListener: (listener) => {
        emit = listener;
        return { remove: () => undefined };
      },
    },
    () => {
      cooldown.reconnected();
    },
  );
  const cooldown = new OriginCooldown(
    { networkFailureThreshold: 1, isOffline: connectivity.isOffline },
    Date.now,
  );
  return {
    cooldown,
    connectivity,
    emit: (state: DeviceNetworkState) => {
      emit(state);
    },
  };
}

test.each([
  { name: 'at the start', states: [] },
  { name: 'in an unknown state', states: [{}] },
  { name: 'without internet access', states: [UNREACHABLE] },
  { name: 'without internet access after offline', states: [OFFLINE, UNREACHABLE] },
])('$name the origin is open and failures count', ({ states }) => {
  const { cooldown, connectivity, emit } = trackedCooldown();
  states.forEach(emit);

  expect(connectivity.isOffline()).toBe(false);
  expect(cooldown.blockedUntil(ORIGIN)).toBeNull();
  cooldown.recordNetworkFailure(ORIGIN);
  expect(cooldown.blockedUntil(ORIGIN)).not.toBeNull();
});

test('failures without a connection do not count', () => {
  const { cooldown, emit } = trackedCooldown();
  emit(OFFLINE);
  cooldown.recordNetworkFailure(ORIGIN);
  expect(cooldown.blockedUntil(ORIGIN)).toBeNull();
});

test.each([
  { name: 'internet access comes back', before: UNREACHABLE, after: [ONLINE], open: true },
  { name: 'the connection comes back', before: ONLINE, after: [OFFLINE, UNREACHABLE], open: true },
  { name: 'the same state repeats', before: UNREACHABLE, after: [UNREACHABLE], open: false },
])('a cooldown ends early is $open when $name', ({ before, after, open }) => {
  const { cooldown, emit } = trackedCooldown();
  emit(before);
  cooldown.recordNetworkFailure(ORIGIN);
  expect(cooldown.blockedUntil(ORIGIN)).not.toBeNull();

  after.forEach(emit);
  expect(cooldown.blockedUntil(ORIGIN) === null).toBe(open);
});
