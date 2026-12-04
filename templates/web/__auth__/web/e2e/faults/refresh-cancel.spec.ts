import { expect, test } from '@playwright/test';

import { refreshUrl, signedIn, signInNewUser } from '../stack/session';

// The IdP delay proxy holds Keycloak's answer to the first refresh grant this long: longer than the API
// request timeout the trace run sets, shorter than the 10 s IdP timeout.
const IDP_HOLD_MS = 6_000;
const COMMIT_SETTLE_MS = 2_000;

test('a refresh the API times out after the IdP rotated keeps the account signed in', async ({
  page,
}) => {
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

  await page.reload();
  await expect(signedIn(page, user)).toBeVisible();
});
