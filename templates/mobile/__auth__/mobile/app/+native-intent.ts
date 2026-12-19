import { appScheme } from '../src/app-scheme';
import { OIDC_REDIRECT_PATH } from '../src/product';
import { applySignInRedirector } from '../src/sign-in/redirect-hook';

export function redirectSystemPath({
  path,
}: {
  readonly path: string;
  readonly initial: boolean;
}): string {
  const adapterTarget = applySignInRedirector(path);
  if (adapterTarget !== undefined) return adapterTarget;
  const route = path.split(/[?#]/, 1)[0];
  return route === `${appScheme()}://${OIDC_REDIRECT_PATH}` || route === `/${OIDC_REDIRECT_PATH}`
    ? '/'
    : path;
}
