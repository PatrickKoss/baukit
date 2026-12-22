import type { FullConfig } from '@playwright/test';
import { allowKeycloakWebOrigin, keycloakStack } from '@baukit/auth-node/keycloak-testing';

import { PRODUCT_NAME } from '../../src/product';

/** The composed development Keycloak unless `E2E_KEYCLOAK_*` variables point elsewhere. */
export const stack = keycloakStack({
  url: 'http://localhost:{{ context.keycloak_host_port }}',
  realm: PRODUCT_NAME,
  webClientId: `${PRODUCT_NAME}-web`,
});

/** Registers the origin that serves the app with the realm's web client and returns the base URL. */
export async function allowAppOrigin(config: FullConfig): Promise<string> {
  const baseURL = config.projects[0]?.use.baseURL;
  if (baseURL === undefined) {
    throw new Error('The stack config must set a baseURL.');
  }
  await allowKeycloakWebOrigin(stack, new URL(baseURL).origin);
  return baseURL;
}
