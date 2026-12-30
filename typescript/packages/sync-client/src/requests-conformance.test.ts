import { afterEach, beforeEach, describe, it, vi } from 'vitest';

import { createRequestQueueConformanceTests } from './requests-conformance.js';
import { dexieDevice, sqliteDevice } from './test-support/request-devices.js';

describe.each([
  ['Dexie', dexieDevice],
  ['Expo SQLite', sqliteDevice],
])('the request queue on the %s store', (_name, createDevice) => {
  for (const testCase of createRequestQueueConformanceTests({ createDevice })) {
    it(testCase.name, () => testCase.run());
  }
});

describe('the request queue without Web Locks and BroadcastChannel', () => {
  beforeEach(() => {
    vi.stubGlobal('navigator', undefined);
    vi.stubGlobal('BroadcastChannel', undefined);
  });
  afterEach(() => {
    vi.unstubAllGlobals();
  });

  for (const testCase of createRequestQueueConformanceTests({ createDevice: sqliteDevice })) {
    it(testCase.name, () => testCase.run());
  }
});
