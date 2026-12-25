import * as Crypto from 'expo-crypto';
import type { IdempotencyKeyStorage, StoredIdempotencyKey } from '@baukit/api-runtime/idempotency';

import { deviceStorage } from './device-storage';
import { PRODUCT_NAME } from './product';

async function storageKey(profileId: string): Promise<string> {
  const digest = await Crypto.digestStringAsync(Crypto.CryptoDigestAlgorithm.SHA256, profileId);
  return `${PRODUCT_NAME}.profile-erasure.v1.` + digest;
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
    get: async () => parseStoredKey(await deviceStorage.get(await storageKey(profileId))),
    set: async (_slot, value) => {
      await deviceStorage.set(await storageKey(profileId), JSON.stringify(value));
    },
    delete: () => forgetErasureRequest(profileId),
  };
}

/** The local erasure calls this too. It can finish without the answer that deletes the key. */
export async function forgetErasureRequest(profileId: string): Promise<void> {
  await deviceStorage.delete(await storageKey(profileId));
}
