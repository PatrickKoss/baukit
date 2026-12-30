import { accountCases } from './requests/conformance-account-cases.js';
import { deliveryCases } from './requests/conformance-delivery-cases.js';
import { laneCases } from './requests/conformance-lane-cases.js';
import { outcomeCases } from './requests/conformance-outcome-cases.js';
import { tabCases } from './requests/conformance-tab-cases.js';
import {
  ConformanceWorld,
  type RequestQueueConformanceAdapter,
  type RequestQueueConformanceTestCase,
} from './requests/conformance-world.js';

export type { RequestConformanceStore } from './requests/conformance-storage.js';
export type {
  RequestConformanceDevice,
  RequestQueueConformanceAdapter,
  RequestQueueConformanceTestCase,
} from './requests/conformance-world.js';

const cases = [...deliveryCases, ...laneCases, ...accountCases, ...tabCases, ...outcomeCases];

/**
 * Checks the request queue on your storage against a server that counts effects. Register each case with
 * your test runner: `it(testCase.name, testCase.run)`.
 */
export function createRequestQueueConformanceTests(
  adapter: RequestQueueConformanceAdapter,
): readonly RequestQueueConformanceTestCase[] {
  return cases.map(([name, scenario]) => ({
    name,
    run: async () => {
      const device = await adapter.createDevice();
      try {
        await scenario(new ConformanceWorld(device));
      } finally {
        await device.dispose?.();
      }
    },
  }));
}
