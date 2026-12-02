import { expect, test } from '@playwright/test';

import { refreshUrl, signedIn, signInNewUser } from '../stack/session';

// The IdP delay proxy holds Keycloak's answer to the first refresh grant this long: longer than the API
// request timeout the trace run sets, shorter than the 10 s IdP timeout.
const IDP_HOLD_MS = 6_000;
const COMMIT_SETTLE_MS = 2_000;

test('a refresh the API times out after the IdP rotated keeps the account signed in', async ({ page }) => {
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
  // The request deadline ended the held refresh: the IdP call it bounds answers 503, or the timeout
  // layer's 504 reaches the browser as a failed request.
  expect(refreshOutcomes).toHaveLength(1);
  expect(['503', 'failed']).toContain(refreshOutcomes[0]);

  await page.reload();
  await expect(signedIn(page, user)).toBeVisible();
});
