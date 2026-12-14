import { describe, expect, it } from 'vitest';

import { SECURITY_HEADERS, securityHeaders } from './index.js';

const OPENER_POLICY = 'Cross-Origin-Opener-Policy';

function openerPolicy(requestUrl: string): string | undefined {
  return securityHeaders({ popupSignIn: true, requestUrl })[OPENER_POLICY];
}

describe('security headers per request', () => {
  it.each(['/', '/callback?code=x&state=y'])(
    'keeps the strict headers for %s without popup sign-in',
    (requestUrl) => {
      expect(securityHeaders({ popupSignIn: false, requestUrl })).toEqual(SECURITY_HEADERS);
    },
  );

  it.each([
    '/',
    '/assets/index.js',
    '/callback',
    '/callback?state=y',
    '/callback?code=x',
    '/search?mystate=y&barcode=x',
    '/callback?next=state#state=y&code=x',
    '/app/sign-in-popup.html',
    '/search?q=/sign-in-popup.html',
  ])('lets %s keep the popups it opens', (requestUrl) => {
    expect(securityHeaders({ popupSignIn: true, requestUrl })).toEqual({
      ...SECURITY_HEADERS,
      [OPENER_POLICY]: 'same-origin-allow-popups',
    });
  });

  it.each([
    '/callback?code=x&state=y',
    '/callback?state=y&iss=z&code=x',
    '/?error=access_denied&state=y',
    '/sign-in-popup.html',
    '/sign-in-popup.html?provider=x',
  ])('sends no opener policy for the sign-in page %s', (requestUrl) => {
    expect(openerPolicy(requestUrl)).toBeUndefined();
    expect(securityHeaders({ popupSignIn: true, requestUrl })).toMatchObject({
      'Cross-Origin-Resource-Policy': 'same-origin',
      'X-Content-Type-Options': 'nosniff',
      'Referrer-Policy': 'no-referrer',
    });
  });
});
