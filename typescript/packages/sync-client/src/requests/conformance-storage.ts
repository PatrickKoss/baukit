import { StorageError, type KeyValueStore } from '@baukit/data-contracts';

import type { RequestStorage } from './contracts.js';

/** The open store of one partition. Two queues may use it at once. */
export interface RequestConformanceStore extends RequestStorage {
  close(): Promise<void>;
}

/** A store that fails when a case says so. */
export class FaultyStorage implements RequestStorage {
  /** The process ended: nothing can be stored any more. */
  isDead = false;
  isFull = false;
  failsDeletes = false;

  constructor(private readonly store: RequestConformanceStore) {}

  async withTransaction<Result>(
    operation: (context: { readonly keyValues: KeyValueStore }) => Result | Promise<Result>,
  ): Promise<Result> {
    if (this.isDead) throw new Error('The process ended.');
    return this.store.withTransaction(({ keyValues }) =>
      operation({ keyValues: this.faulty(keyValues) }),
    );
  }

  private faulty(keyValues: KeyValueStore): KeyValueStore {
    return {
      get: (key) => keyValues.get(key),
      clear: () => keyValues.clear(),
      clearPrefix: (prefix) => keyValues.clearPrefix(prefix),
      set: (key, value) =>
        this.isFull
          ? Promise.reject(new StorageError('storage_quota_exceeded', 'The storage is full.'))
          : keyValues.set(key, value),
      delete: (key) =>
        this.failsDeletes
          ? Promise.reject(new Error('The deletion failed.'))
          : keyValues.delete(key),
    };
  }
}
