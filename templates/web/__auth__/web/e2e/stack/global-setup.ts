import { chromium, expect, type Browser, type FullConfig } from '@playwright/test';
import { allowKeycloakWebOrigin } from '@baukit/auth-node/keycloak-testing';

import { stack } from './keycloak';
import { ACCOUNT_KEY, savedSession, writeSavedSession, type SavedSession } from './saved-state';
import { recordIssuedTokens, signedIn, signInNewUser } from './session';

async function signIn(browser: Browser, baseURL: string): Promise<SavedSession> {
  const context = await browser.newContext({ baseURL });
  try {
    const issuedTokens = recordIssuedTokens(context);
    await signInNewUser(await context.newPage());
    return requireSession(savedSession(await context.storageState(), await issuedTokens()));
  } finally {
    await context.close();
  }
}

/** Starts a page from the session and returns the session as that page left it, with a new cookie. */
async function reopen(
  browser: Browser,
  baseURL: string,
  { account, storageState }: SavedSession,
): Promise<SavedSession> {
  const context = await browser.newContext({ baseURL, storageState });
  try {
    const issuedTokens = recordIssuedTokens(context);
    const page = await context.newPage();
    await page.goto('/');
    await expect(
      signedIn(page, account),
      'a page that starts from the saved browser state must be signed in',
    ).toBeVisible();
    return requireSession(savedSession(await context.storageState(), await issuedTokens()));
  } finally {
    await context.close();
  }
}

function requireSession(session: SavedSession | undefined): SavedSession {
  if (session === undefined) {
    throw new Error(`the signed-in page has no session cookie or no account hint ${ACCOUNT_KEY}`);
  }
  return session;
}

export default async function globalSetup(config: FullConfig): Promise<void> {
  const baseURL = config.projects[0]?.use.baseURL;
  if (baseURL === undefined) {
    throw new Error('The stack config must set a baseURL.');
  }
  await allowKeycloakWebOrigin(stack, new URL(baseURL).origin);

  const browser = await chromium.launch();
  try {
    const session = await signIn(browser, baseURL);
    await writeSavedSession(await reopen(browser, baseURL, session));
  } finally {
    await browser.close();
  }
}
