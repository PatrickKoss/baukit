{% if context.pwa and not context.web %}import {
  type ScopedPersistenceRegistryStore,
  type TransactionalStorageStore,
  WebStorageScopedPersistenceRegistryStore,
} from '@baukit/data-contracts';
import { openDexieStore } from '@baukit/data-contracts-dexie';
import { Dexie } from 'dexie';

import type { Item } from './api';
import { PRODUCT_NAME } from './product';

export const partitionRegistry: ScopedPersistenceRegistryStore =
  new WebStorageScopedPersistenceRegistryStore(
    () => localStorage,
    `${PRODUCT_NAME}.local-data-registry.v1`,
  );

export function openPartition(storeName: string): Promise<TransactionalStorageStore<Item>> {
  return openDexieStore<Item>(storeName);
}

/** Another open tab closes its connection when the browser asks for the deletion. */
export async function deletePartition(storeName: string): Promise<void> {
  await new Dexie(storeName).delete();
}
{% endif %}