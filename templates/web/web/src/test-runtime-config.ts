import type { RuntimeConfig } from './runtime-config';

/** The config every unit test starts with: the local development values. */
export const TEST_RUNTIME_CONFIG: RuntimeConfig = {
  apiUrl: 'http://localhost:{{ context.api_host_port }}',
  posthogHost: undefined,
  mediaOrigin: undefined,
  suiteHubApiUrl: undefined,
{% if context.auth_oidc %}  oidcIssuer: 'http://localhost:{{ context.keycloak_host_port }}/realms/{{ context.app_name }}',
  oidcClientId: undefined,
  oidcAudience: undefined,
  oidcResource: undefined,
  oidcScopes: undefined,
  oidcOfflineAccess: undefined,
{% elif context.auth_clerk %}  clerkPublishableKey: undefined,
  localOidcIssuer: 'http://localhost:{{ context.keycloak_host_port }}/realms/{{ context.app_name }}',
{% elif context.auth_workos %}  workosClientId: undefined,
  localOidcIssuer: 'http://localhost:{{ context.keycloak_host_port }}/realms/{{ context.app_name }}',
{% endif %}};
