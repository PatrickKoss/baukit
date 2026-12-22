import { appScheme } from '../src/app-scheme';
import { rememberLaterLink, rememberStartLink } from '../src/opened-link';
import { OIDC_REDIRECT_PATH } from '../src/product';
import { applySignInRedirector } from '../src/sign-in/redirect-hook';

function redirectPath(path: string): string {
  const adapterTarget = applySignInRedirector(path);
  if (adapterTarget !== undefined) return adapterTarget;
  const route = path.split(/[?#]/, 1)[0];
  return route === `${appScheme()}://${OIDC_REDIRECT_PATH}` || route === `/${OIDC_REDIRECT_PATH}`
    ? '/'
    : path;
}

export function redirectSystemPath({
  path,
  initial,
}: {
  readonly path: string;
  readonly initial: boolean;
}): string {
  const target = redirectPath(path);
  if (initial) rememberStartLink(path, target, redirectPath);
  else rememberLaterLink(target);
  return target;
}
