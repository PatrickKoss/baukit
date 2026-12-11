import { describe, it } from 'vitest';

import {
  type DifferentialStoreFactory,
  type StorageDifferentialOptions,
  checkStorageDifferential,
} from './differential.js';

const DIFFERENTIAL_TIMEOUT_MS = 60_000;

/**
 * Registers a test that holds the adapter equal to `InMemoryStore` on seeded command
 * streams. `makeStore` must return a fresh, empty store on every call.
 */
export function describeStorageDifferentialContract(
  makeStore: DifferentialStoreFactory,
  options?: StorageDifferentialOptions,
): void {
  describe('InMemoryStore differential', () => {
    it(
      'returns what InMemoryStore returns on generated command streams',
      async () => {
        await checkStorageDifferential(makeStore, options);
      },
      DIFFERENTIAL_TIMEOUT_MS,
    );
  });
}
