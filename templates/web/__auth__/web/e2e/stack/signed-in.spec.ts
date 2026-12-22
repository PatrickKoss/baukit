import { expect } from '@playwright/test';

import { signedIn, signInButton } from './session';
import { test } from './signed-in';

test('a page starts signed in and stays so after a reload', async ({ page, user }) => {
  await expect(signedIn(page, user)).toBeVisible();
  await page.reload();
  await expect(signedIn(page, user)).toBeVisible();
});

test('a page starts signed in when the test does not ask for the user', async ({ page }) => {
  await page.goto('/');
  await expect(page.getByText(/^Signed in as /u)).toBeVisible();
});

test('a test can sign its user out', async ({ page, user }) => {
  await page.getByRole('button', { name: 'Profile' }).click();
  await page.getByRole('menuitem', { name: 'Sign out' }).click();
  await expect(signInButton(page)).toBeVisible();
  await expect(signedIn(page, user)).toHaveCount(0);
});
