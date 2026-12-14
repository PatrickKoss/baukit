{% if context.auth_enabled %}import { PRODUCT_NAME } from './product';
{% endif %}import type { RuntimeConfig } from './runtime-config';

/** The config every unit test starts with: the local development values. */
export const TEST_RUNTIME_CONFIG: RuntimeConfig = {
  apiUrl: 'http://localhost:{{ context.api_host_port }}',
  posthogHost: undefined,
  mediaOrigin: undefined,
  suiteHubApiUrl: undefined,
  imprintUrl: undefined,
  privacyPolicyUrl: undefined,
  termsUrl: undefined,
  accessibilityUrl: undefined,
{% if context.auth_oidc %}  oidcIssuer: `http://localhost:{{ context.keycloak_host_port }}/realms/${PRODUCT_NAME}`,
  oidcClientId: undefined,
  oidcAudience: undefined,
  oidcResource: undefined,
  oidcScopes: undefined,
  oidcOfflineAccess: undefined,
{% elif context.auth_clerk %}  clerkPublishableKey: undefined,
  localOidcIssuer: `http://localhost:{{ context.keycloak_host_port }}/realms/${PRODUCT_NAME}`,
{% elif context.auth_workos %}  workosClientId: undefined,
  localOidcIssuer: `http://localhost:{{ context.keycloak_host_port }}/realms/${PRODUCT_NAME}`,
{% endif %}};
