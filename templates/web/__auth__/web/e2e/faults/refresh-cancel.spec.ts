import { expect, test } from '@playwright/test';

import { refreshUrl, signedIn, signInNewUser } from '../stack/session';
import { compose } from './compose';

// Longer than the API request timeout the trace run sets, shorter than the 10 s IdP timeout.
const IDP_STALL_MS = 6_000;
const COMMIT_SETTLE_MS = 2_000;

test('a refresh the API times out while the IdP stalls keeps the account signed in', async ({ page }) => {
  const user = await signInNewUser(page);

  const refreshOutcomes: string[] = [];
  page.context().on('response', (response) => {
    if (response.url() === refreshUrl) refreshOutcomes.push(String(response.status()));
  });
  page.context().on('requestfailed', (request) => {
    if (request.url() === refreshUrl) refreshOutcomes.push('failed');
  });

  compose('pause', 'keycloak');
  try {
    await page.reload();
    await page.waitForTimeout(IDP_STALL_MS);
  } finally {
    compose('unpause', 'keycloak');
  }
  // The request deadline ended the stalled refresh: the timeout layer's 504 reaches the browser as a failed
  // request, and an IdP call bounded by the deadline answers 503.
  expect(refreshOutcomes).toHaveLength(1);
  expect(['failed', '503', '504']).toContain(refreshOutcomes[0]);
  await page.waitForTimeout(COMMIT_SETTLE_MS);

  await page.reload();
  await expect(signedIn(page, user)).toBeVisible();
});
