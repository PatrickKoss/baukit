import { expect, test } from '@playwright/test';

import { refreshUrl, signedIn, signInNewUser } from '../stack/session';
import { compose } from './compose';

const IDP_STALL_MS = 3_000;

test('a refresh the browser abandons while the IdP stalls keeps the account signed in', async ({ browser }) => {
  const first = await browser.newContext();
  const page = await first.newPage();
  const user = await signInNewUser(page);
  const saved = await first.storageState();

  compose('pause', 'keycloak');
  try {
    const sent = page.waitForRequest(refreshUrl);
    void page.reload().catch(() => undefined);
    await sent;
    await page.waitForTimeout(IDP_STALL_MS);
    await first.close();
  } finally {
    compose('unpause', 'keycloak');
  }

  const retry = await browser.newContext({ storageState: saved });
  const again = await retry.newPage();
  await again.goto('/');
  await expect(signedIn(again, user)).toBeVisible();
  await retry.close();
});
