import { randomUUID } from 'node:crypto';

import { recordIssuedTokens } from '@baukit/auth-node/session-testing';
import { isRecord, isString } from '@baukit/type-guards';
import { expect, test, type Page } from '@playwright/test';

import { PRODUCT_NAME } from '../../src/product';
import { apiUrl, refreshUrl, signedIn, signInButton, signInNewUser } from './session';

const REGISTRY_KEY = `${PRODUCT_NAME}:local-data-registry:v1`;

/** Signs a new user in and returns them with the access token and the profile of their session. */
async function openAccount(page: Page) {
  const issuedTokens = recordIssuedTokens(page.context(), apiUrl);
  const user = await signInNewUser(page);
  const headers = { authorization: `Bearer ${(await issuedTokens()).at(-1) ?? ''}` };
  const response = await page.request.get(`${apiUrl}/me`, { headers });
  const profile: unknown = await response.json();
  if (!isRecord(profile) || !isString(profile['id'])) throw new Error('the profile has no id');
  return { user, headers, profileId: profile['id'] };
}

function registry(page: Page): Promise<string> {
  return page.evaluate((key) => localStorage.getItem(key) ?? '', REGISTRY_KEY);
}

test('a browser that heard nothing of the deletion deletes its data at the next start', async ({
  browser,
  page,
}) => {
  const other = await browser.newPage();
  const { user: otherUser, profileId: otherProfile } = await openAccount(other);
  const { headers, profileId } = await openAccount(page);
  await expect.poll(() => registry(page)).toContain(profileId);
  await page.goto('about:blank');

  const erased = await page.request.delete(`${apiUrl}/me`, {
    headers: { ...headers, 'idempotency-key': `erase-${randomUUID()}` },
  });
  expect([200, 202]).toContain(erased.status());
  const refusal = page.waitForResponse(refreshUrl);
  await page.goto('/');

  const answer = await refusal;
  expect(answer.status()).toBe(401);
  expect(await answer.text()).toContain('"profile_erased"');
  await expect(signInButton(page)).toBeVisible();
  await expect.poll(() => registry(page)).not.toContain(profileId);

  await other.reload();
  await expect(signedIn(other, otherUser)).toBeVisible();
  expect(await registry(other)).toContain(otherProfile);
  await other.close();
});
