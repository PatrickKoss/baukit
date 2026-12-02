{% if context.auth_oidc %}import { BrowserSessionClient } from '@baukit/auth-web';

import { apiBaseUrl } from './api-base-url';
import { PRODUCT_NAME } from './product';
import { runtimeConfig } from './runtime-config';
import type { SignInPort } from './sign-in/port';
import { createSignInPort } from './sign-in/provider-client';

const config = runtimeConfig();

export const authClient: SignInPort = createSignInPort(
  'local Keycloak',
  () =>
    new BrowserSessionClient({
      apiBaseUrl,
      issuer: config.oidcIssuer,
      clientId: config.oidcClientId ?? `${PRODUCT_NAME}-web`,
      redirectUri: `${window.location.origin}/`,
      scopes: config.oidcScopes?.trim().split(/\s+/u) ?? ['openid', 'profile', 'email'],
      ...(config.oidcAudience === undefined ? {} : { audience: config.oidcAudience }),
      ...(config.oidcResource === undefined ? {} : { resource: config.oidcResource }),
      offlineAccess: config.oidcOfflineAccess ?? true,
      storageKeyPrefix: `${PRODUCT_NAME}:oidc`,
    }),
);
{% else %}import type { SignInPort } from './sign-in/port';
import { createLocalSignIn } from './sign-in/local';
import { createProductionSignIn } from './sign-in/production';

// Vite replaces MODE at build time, so a production bundle drops the local adapter.
export const authClient: SignInPort =
  import.meta.env.MODE === 'production' ? createProductionSignIn() : createLocalSignIn();
{% endif %}