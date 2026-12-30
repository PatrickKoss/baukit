import { appScheme } from '../src/app-scheme';
import { staysOnDeletion } from '../src/link-during-deletion';
import { rememberLaterLink, rememberStartLink } from '../src/opened-link';
import { OIDC_REDIRECT_PATH } from '../src/product';
import { applySignInRedirector } from '../src/sign-in/redirect-hook';

{% if context.auth_clerk %}/**
 * On Android, Clerk's hosted sign-in calls the app back with `clerk://<package>.hosted-callback`.
 * https://github.com/clerk/javascript/blob/main/packages/expo/app.plugin.js
 */
const CLERK_CALLBACK = 'clerk://';

{% endif %}function redirectPath(path: string): string {
  const adapterTarget = applySignInRedirector(path);
  if (adapterTarget !== undefined) return adapterTarget;
{% if context.auth_clerk %}  if (path.startsWith(CLERK_CALLBACK)) return '/';
{% endif %}  const route = path.split(/[?#]/, 1)[0];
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
}): string | null {
  const target = redirectPath(path);
  if (initial) {
    rememberStartLink(path, target, redirectPath);
    return target;
  }
  return staysOnDeletion(rememberLaterLink(target)) ? null : target;
}
