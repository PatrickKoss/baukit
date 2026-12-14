/**
 * Response headers every page of a built web app carries next to its policy.
 * COEP stays unset: `require-corp` blocks third-party images and analytics
 * that do not send CORP themselves.
 */
export const SECURITY_HEADERS: Readonly<Record<string, string>> = {
  'Cross-Origin-Opener-Policy': 'same-origin',
  'Cross-Origin-Resource-Policy': 'same-origin',
  'X-Content-Type-Options': 'nosniff',
  'Referrer-Policy': 'no-referrer',
};

const OPENER_POLICY = 'Cross-Origin-Opener-Policy';
const POPUP_START_PATH = '/sign-in-popup.html';

export interface SecurityHeaderOptions {
  /** The app signs in through a popup, so its pages must keep the popups they open. */
  readonly popupSignIn: boolean;
  /** The request target, such as `/callback?code=x&state=y`. */
  readonly requestUrl: string;
}

/** Whether a request returns from the identity provider: `state` with `code` or `error`. */
export function isSignInCallback(requestUrl: string): boolean {
  const query = new URLSearchParams(/\?([^#]*)/u.exec(requestUrl)?.[1]);
  return query.has('state') && (query.has('code') || query.has('error'));
}

function staysConnectedToOpener(requestUrl: string): boolean {
  return isSignInCallback(requestUrl) || /^[^?#]*/u.exec(requestUrl)?.[0] === POPUP_START_PATH;
}

/**
 * The security headers for one request. Without popup sign-in these are `SECURITY_HEADERS`. With
 * it, pages send `same-origin-allow-popups`. The sign-in callback and `/sign-in-popup.html`, the
 * page a popup may start on, send no opener policy, because the popup comes from or goes to the
 * identity provider and any other value would cut its opener.
 */
export function securityHeaders(options: SecurityHeaderOptions): Readonly<Record<string, string>> {
  if (!options.popupSignIn) {
    return SECURITY_HEADERS;
  }
  if (!staysConnectedToOpener(options.requestUrl)) {
    return { ...SECURITY_HEADERS, [OPENER_POLICY]: 'same-origin-allow-popups' };
  }
  return Object.fromEntries(
    Object.entries(SECURITY_HEADERS).filter(([name]) => name !== OPENER_POLICY),
  );
}
