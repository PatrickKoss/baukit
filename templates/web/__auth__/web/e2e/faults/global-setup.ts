import type { FullConfig } from '@playwright/test';

import { allowAppOrigin } from '../stack/keycloak';

/** Sends no session refresh, because the fault proxy holds the answer to the first one. */
export default async function globalSetup(config: FullConfig): Promise<void> {
  await allowAppOrigin(config);
}
