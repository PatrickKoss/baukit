import Constants from 'expo-constants';
import * as AuthSession from 'expo-auth-session';
import * as Crypto from 'expo-crypto';
import { completeExpoAuthSession, createExpoOidcClient } from '@baukit/auth-native/expo';
{% if context.pwa and not context.web %}import { BrowserSessionClient } from '@baukit/auth-web';
import { Platform } from 'react-native';

import { apiBaseUrl } from '../api-base-url';
{% endif %}
import { authStorage } from '../auth-storage';
import { i18n } from '../localization/i18n';
import { MOBILE_OIDC_CLIENT_ID, OIDC_REDIRECT_PATH, PRODUCT_NAME } from '../product';
{% if context.pwa and not context.web %}import { browserSignInClient } from './browser-client';
{% endif %}import { decorateSignInClient } from './client-hook';
import type { SignInAdapter, SignInClient } from './port';
{% if context.pwa and not context.web %}import { webRedirectUri, webSessionEnvironment } from './web-address';
{% endif %}
completeExpoAuthSession();

const configuredIssuer: unknown = Constants.expoConfig?.extra?.['localOidcIssuer'];
const issuer =
  typeof configuredIssuer === 'string' && configuredIssuer !== ''
    ? configuredIssuer
    : `http://localhost:{{ context.keycloak_host_port }}/realms/${PRODUCT_NAME}`;

function nativeClient(): SignInClient {
  const storageKeyPrefix = `${PRODUCT_NAME}.local-oidc`;
  const client = createExpoOidcClient(
    {
      issuer,
      clientId: MOBILE_OIDC_CLIENT_ID,
      redirectUri: AuthSession.makeRedirectUri({ scheme: PRODUCT_NAME, path: OIDC_REDIRECT_PATH }),
      scopes: [],
      offlineAccess: false,
      locale: () => i18n.resolvedLanguage,
      storageKeyPrefix,
    },
    {
      randomBytes: (size) => Crypto.getRandomBytesAsync(size),
      storage: authStorage,
    },
  );
  return decorateSignInClient(client, {
    storage: authStorage,
    storageKeyPrefix,
    scheme: PRODUCT_NAME,
  });
}
{% if context.pwa and not context.web %}
/** The web build redeems the code through the backend's `/auth/session`, which keeps the refresh token. */
function browserClient(): SignInClient {
  const environment = webSessionEnvironment();
  return browserSignInClient(
    () =>
      new BrowserSessionClient(
        {
          apiBaseUrl,
          issuer,
          clientId: `${PRODUCT_NAME}-web`,
          redirectUri: webRedirectUri(),
          scopes: [],
          offlineAccess: false,
          locale: () => i18n.resolvedLanguage,
          storageKeyPrefix: `${PRODUCT_NAME}:local-oidc`,
        },
        environment,
      ),
  );
}
{% endif %}
/** Authorization code with PKCE in the system browser against the local Keycloak realm. */
export const signInAdapter: SignInAdapter = {
  providerLabel: 'local Keycloak',
  client: {% if context.pwa and not context.web %}Platform.OS === 'web' ? browserClient() : {% endif %}nativeClient(),
};
