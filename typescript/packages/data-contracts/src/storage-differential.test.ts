import { describe, expect, it } from 'vitest';

import type { TransactionalStorageStore } from './contracts.js';
import {
  type DifferentialRecord,
  StorageDivergenceError,
  checkStorageDifferential,
} from './differential.js';
import { InMemoryStore } from './memory.js';

const MAX_SHRUNK_STEPS = 4;

/** An InMemoryStore whose clearPrefix outside a transaction deletes only the key equal to the prefix. */
function prefixBugStore(): TransactionalStorageStore<DifferentialRecord> {
  const store = new InMemoryStore<DifferentialRecord>();
  const keyValues = store.keyValues;
  keyValues.clearPrefix = (prefix: string): Promise<void> => keyValues.delete(prefix);
  return store;
}

describe('checkStorageDifferential', () => {
  it('passes when the adapter behaves like InMemoryStore', async () => {
    await checkStorageDifferential(() => Promise.resolve(new InMemoryStore<DifferentialRecord>()));
  });

  it('reports a short failing stream for a planted divergence', async () => {
    const error: unknown = await checkStorageDifferential(() =>
      Promise.resolve(prefixBugStore()),
    ).catch((cause: unknown) => cause);
    if (!(error instanceof StorageDivergenceError))
      throw new Error(`expected a divergence, got ${String(error)}`);
    const divergence = error;
    expect(divergence.steps.length).toBeLessThanOrEqual(MAX_SHRUNK_STEPS);
    expect(divergence.steps.length).toBeLessThan(divergence.originalLength);
    expect(divergence.message).toContain('adapter diverged from InMemoryStore');
    expect(divergence.steps.map((step) => step.command.kind)).toContain('kv.clearPrefix');
  });
});
