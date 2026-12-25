import type { IdempotencyKeyStorage, StoredIdempotencyKey } from '@baukit/api-runtime/idempotency';

import { PRODUCT_NAME } from './product';

async function storageKey(profileId: string): Promise<string> {
  const digest = await crypto.subtle.digest('SHA-256', new TextEncoder().encode(profileId));
  const hex = Array.from(new Uint8Array(digest), (byte) => byte.toString(16).padStart(2, '0')).join(
    '',
  );
  return `${PRODUCT_NAME}:profile-erasure:v1:` + hex;
}

function parseStoredKey(serialized: string | null): StoredIdempotencyKey | null {
  if (serialized === null) return null;
  const value: unknown = JSON.parse(serialized);
  if (typeof value !== 'object' || value === null)
    throw new TypeError('Invalid stored erasure key.');
  const key: unknown = Reflect.get(value, 'key');
  const createdAtMs: unknown = Reflect.get(value, 'createdAtMs');
  if (typeof key !== 'string' || typeof createdAtMs !== 'number' || !Number.isFinite(createdAtMs)) {
    throw new TypeError('Invalid stored erasure key.');
  }
  return { key, createdAtMs };
}

/**
 * Where the one deletion request of a profile keeps its idempotency key, so that a try after a lost
 * answer repeats the same request.
 */
export function erasureRequestKey(profileId: string): IdempotencyKeyStorage {
  return {
    get: async () => parseStoredKey(localStorage.getItem(await storageKey(profileId))),
    set: async (_slot, value) => {
      localStorage.setItem(await storageKey(profileId), JSON.stringify(value));
    },
    delete: () => forgetErasureRequest(profileId),
  };
}

/** The local erasure calls this too. It can finish without the answer that deletes the key. */
export async function forgetErasureRequest(profileId: string): Promise<void> {
  localStorage.removeItem(await storageKey(profileId));
}
