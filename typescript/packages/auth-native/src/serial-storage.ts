import { createCallQueue } from '@baukit/async';

import type { SecureStoragePort } from './native-oidc-types.js';

/** Applies storage calls in the order they were made, so a slow write cannot undo a later delete. */
export function serialStorage(storage: SecureStoragePort): SecureStoragePort {
  const enqueue = createCallQueue();
  return {
    get: (key) => enqueue(() => storage.get(key)),
    set: (key, value) => enqueue(() => storage.set(key, value)),
    delete: (key) => enqueue(() => storage.delete(key)),
  };
}
