import { expect, test, type Page } from '@playwright/test';
import { createKeycloakTestUser, signInWithKeycloak } from '@baukit/auth-node/keycloak-testing';

import { stack } from './keycloak';
import { apiUrl, signedIn, signInButton } from './session';

const CODE = 'one-time-7Q2K9XW4';
const LINK = `/?invite=${CODE}`;
const HOLD_URL = `${apiUrl}/auth/session/return`;

const invitation = (page: Page) => page.getByText(`Invitation ${CODE}`);

async function redemptions(page: Page): Promise<string[]> {
  const codes: string[] = [];
  await page.route('**/invitations/redeem', async (route) => {
    codes.push(route.request().postData() ?? '');
    await route.fulfill({ status: 204 });
  });
  return codes;
}

function addressesAfterLeaving(page: Page): string[] {
  const addresses: string[] = [];
  page.on('framenavigated', (frame) => {
    if (frame === page.mainFrame()) addresses.push(frame.url());
  });
  return addresses;
}

async function browserStorage(page: Page): Promise<string> {
  const { cookies, origins } = await page.context().storageState({ indexedDB: true });
  const tab = await page.evaluate(() => JSON.stringify(sessionStorage));
  return JSON.stringify([cookies, origins, tab]);
}

test('a link with a one-time code opens after the sign-in and redeems once', async ({ page }) => {
  const redeemed = await redemptions(page);
  const user = await createKeycloakTestUser(stack);
  await page.goto(LINK);
  await expect(signInButton(page)).toBeVisible();
  const addresses = addressesAfterLeaving(page);
  const held = page.waitForResponse(
    (response) => response.url() === HOLD_URL && response.request().method() === 'POST',
  );
  await signInButton(page).click();
  expect((await held).status()).toBe(204);
  await signInWithKeycloak(page, user, stack);

  await expect(signedIn(page, user)).toBeVisible();
  await expect(invitation(page)).toBeVisible();
  expect(redeemed).toEqual([]);
  expect(new URL(page.url()).search).toBe('');
  expect(addresses.join('\n')).not.toContain(CODE);
  expect(await browserStorage(page)).not.toContain(CODE);

  await page.getByRole('button', { name: 'Accept invitation' }).click();
  await expect(page.getByText('Invitation accepted')).toBeVisible();
  await page.reload();
  await expect(signedIn(page, user)).toBeVisible();
  await expect(invitation(page)).toBeHidden();
  expect(redeemed).toEqual([CODE]);
  const cookies = await page.context().cookies(apiUrl);
  expect(cookies.filter(({ name }) => name.endsWith('-return'))).toEqual([]);
});

test('the next account in the browser does not see the page', async ({ page }) => {
  const [first, second] = [
    await createKeycloakTestUser(stack),
    await createKeycloakTestUser(stack),
  ];
  await page.goto(LINK);
  await signInButton(page).click();
  await signInWithKeycloak(page, first, stack);
  await expect(invitation(page)).toBeVisible();
  await page.context().clearCookies();
  await page.goto('/');
  await signInButton(page).click();
  await signInWithKeycloak(page, second, stack);
  await expect(signedIn(page, second)).toBeVisible();
  await expect(invitation(page)).toBeHidden();
  expect(await browserStorage(page)).not.toContain(CODE);
});

test('the sign-in opens the start page when the backend holds nothing', async ({ page }) => {
  await page.route(HOLD_URL, (route) => route.abort());
  const user = await createKeycloakTestUser(stack);
  await page.goto(LINK);
  await signInButton(page).click();
  await signInWithKeycloak(page, user, stack);
  await expect(signedIn(page, user)).toBeVisible();
  await expect(invitation(page)).toBeHidden();
});
