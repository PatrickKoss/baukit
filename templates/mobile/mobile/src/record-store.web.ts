{% if context.pwa and not context.web %}import { openDexieStore } from '@baukit/data-contracts-dexie';

import type { AppPreferenceRecord } from './app-preferences';
import { PRODUCT_NAME } from './product';
import type { AppPreferenceStore } from './record-store';

export function openAppPreferenceStore(): Promise<AppPreferenceStore> {
  return openDexieStore<AppPreferenceRecord>(`${PRODUCT_NAME}-preferences`);
}
{% endif %}