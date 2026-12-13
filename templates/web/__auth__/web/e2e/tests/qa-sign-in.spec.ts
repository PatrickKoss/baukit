import { expect, test } from '@playwright/test';

import { qaConfig } from '../qa.config';
import { stubApi } from './qa';

const SIGN_IN_BUTTONS = [
  { path: '/', name: /^Sign in with / },
  { path: '/?page=delete-profile', name: 'Sign in to delete your account' },
] as const;

test.describe('sign-in provider outage @logic', () => {
  for (const { path, name } of SIGN_IN_BUTTONS) {
    test(`${path} says that sign-in did not open`, async ({ page }) => {
      const uncaught: string[] = [];
      page.on('pageerror', (error) => uncaught.push(error.message));
      await stubApi(page, qaConfig.apiStubs);
      await page.route('**/.well-known/openid-configuration', (route) =>
        route.abort('connectionrefused'),
      );
      await page.goto(path);

      await page.getByRole('button', { name }).click();

      await expect(page.getByRole('alert')).toHaveText('Could not open sign-in. Try again.');
      expect(uncaught).toEqual([]);
    });
  }
});
