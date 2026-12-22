import { expect } from '@playwright/test';

import { refreshUrl, signedIn, signInButton } from './session';
import { test } from './signed-in';

test.describe.configure({ mode: 'serial' });

let subject: string;
let lastCookies: unknown;

test('a page starts signed in, and each load replaces its cookie', async ({
  account,
  context,
  page,
}) => {
  const startCookies = await context.cookies(refreshUrl);
  await page.goto('/');
  await expect(signedIn(page, account)).toBeVisible();
  await page.reload();
  await expect(signedIn(page, account)).toBeVisible();

  subject = account.subject;
  lastCookies = await context.cookies(refreshUrl);
  expect(lastCookies).not.toEqual(startCookies);
});

test('the next test of the worker continues with the newest cookie', async ({
  account,
  context,
  page,
}) => {
  expect(account.subject).toBe(subject);
  expect(await context.cookies(refreshUrl)).toEqual(lastCookies);
  await page.goto('/');
  await expect(signedIn(page, account)).toBeVisible();

  await page.getByRole('button', { name: 'Profile' }).click();
  await page.getByRole('menuitem', { name: 'Sign out' }).click();
  await expect(signInButton(page)).toBeVisible();
});

test('a test after a sign-out starts signed in as a new user', async ({ account, page }) => {
  expect(account.subject).not.toBe(subject);
  await page.goto('/');
  await expect(signedIn(page, account)).toBeVisible();
});
