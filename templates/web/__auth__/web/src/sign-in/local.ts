import { BrowserSessionClient, type BrowserSessionEnvironment } from '@baukit/auth-web';

import { apiBaseUrl } from '../api-base-url';
import { catalogLanguage } from '../localization/language';
import { PRODUCT_NAME } from '../product';
import { runtimeConfig, RuntimeConfigError } from '../runtime-config';
import type { SignInPort } from './port';
import { createSignInPort } from './provider-client';

function localIssuer(): string {
  const issuer = runtimeConfig().localOidcIssuer;
  if (issuer === undefined) {
    throw new RuntimeConfigError('local sign-in needs localOidcIssuer in the runtime config');
  }
  return issuer;
}

/** Authorization code with PKCE against the product's local Keycloak realm. */
export function createLocalSignIn(environment?: BrowserSessionEnvironment): SignInPort {
  return createSignInPort('local Keycloak', () => {
    const config = {
      apiBaseUrl,
      issuer: localIssuer(),
      clientId: `${PRODUCT_NAME}-web`,
      redirectUri: `${window.location.origin}/`,
      scopes: [],
      offlineAccess: false,
      locale: () => catalogLanguage(),
      storageKeyPrefix: `${PRODUCT_NAME}:local-oidc`,
    };
    return environment === undefined
      ? new BrowserSessionClient(config)
      : new BrowserSessionClient(config, environment);
  });
}
