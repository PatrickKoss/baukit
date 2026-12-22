import { expect, test } from '@playwright/test';

import { refreshUrl, signedIn, signInNewUser } from '../stack/session';

// The IdP delay proxy holds Keycloak's answer to the first refresh grant this long: longer than the API
// request timeout the trace run sets, shorter than the 10 s IdP timeout.
const IDP_HOLD_MS = 6_000;
const COMMIT_SETTLE_MS = 2_000;
// The detached refresh stored the new token by then, so the first reload is signed in. The wait is for an
// inline refresh. The deadline cuts it off after the IdP rotated, and its reservation makes every other
// refresh answer 503 while it stands. It lapses after 10 s without an answer from its owner, and each
// refresh counts at most 1.6 s of them, so the page has to keep asking for about 14 s. The next refresh
// then sends the old refresh token.
const RESERVATION_LAPSE_MS = 30_000;
const RELOAD_INTERVAL_MS = 250;

test('a refresh the API times out after the IdP rotated keeps the account signed in', async ({
  page,
}) => {
  test.setTimeout(IDP_HOLD_MS + COMMIT_SETTLE_MS + RESERVATION_LAPSE_MS + 30_000);
  const user = await signInNewUser(page);

  const refreshOutcomes: string[] = [];
  page.context().on('response', (response) => {
    if (response.url() === refreshUrl) refreshOutcomes.push(String(response.status()));
  });
  page.context().on('requestfailed', (request) => {
    if (request.url() === refreshUrl) refreshOutcomes.push('failed');
  });

  await page.reload();
  await page.waitForTimeout(IDP_HOLD_MS + COMMIT_SETTLE_MS);
  // The request deadline answers 504 while the IdP answer is held. The 504 leaves outside the CORS layer,
  // so the browser sees a failed request, and the detached refresh commits in the background once the
  // proxy releases the answer. A 503 is the inline refresh: the IdP call ran under the request deadline.
  expect(refreshOutcomes).toHaveLength(1);
  expect(['503', 'failed']).toContain(refreshOutcomes[0]);

  await expect(async () => {
    const refreshed = page.waitForResponse(refreshUrl);
    await page.reload();
    expect((await refreshed).status()).not.toBe(503);
  }).toPass({ intervals: [RELOAD_INTERVAL_MS], timeout: RESERVATION_LAPSE_MS });
  await expect(signedIn(page, user)).toBeVisible();
});
