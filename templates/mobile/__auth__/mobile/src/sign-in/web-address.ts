{% if context.auth_oidc and context.pwa and not context.web %}import { routedSessionEnvironment } from '@baukit/auth-web';

type WebSessionEnvironment = ReturnType<typeof routedSessionEnvironment>;

let environment: WebSessionEnvironment | undefined;

export function webRedirectUri(): string {
  return `${window.location.origin}/`;
}

/**
 * The first call takes the provider's answer out of the address. `index.ts` makes it before Expo
 * Router loads, because the router reads the address then and writes it back into the history later.
 */
export function webSessionEnvironment(): WebSessionEnvironment {
  environment ??= routedSessionEnvironment(webRedirectUri());
  return environment;
}
{% endif %}