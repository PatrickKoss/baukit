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

/**
 * The security headers for one request. Without popup sign-in these are `SECURITY_HEADERS`. With
 * it, pages send `same-origin-allow-popups` and the sign-in callback sends no opener policy,
 * because the popup arrives from the identity provider and any other value would cut its opener.
 */
export function securityHeaders(options: SecurityHeaderOptions): Readonly<Record<string, string>> {
  if (!options.popupSignIn) {
    return SECURITY_HEADERS;
  }
  if (!isSignInCallback(options.requestUrl)) {
    return { ...SECURITY_HEADERS, [OPENER_POLICY]: 'same-origin-allow-popups' };
  }
  return Object.fromEntries(
    Object.entries(SECURITY_HEADERS).filter(([name]) => name !== OPENER_POLICY),
  );
}
