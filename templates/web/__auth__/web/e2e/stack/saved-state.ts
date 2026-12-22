import { randomUUID } from 'node:crypto';
import { mkdir, rename, writeFile } from 'node:fs/promises';
import { dirname } from 'node:path';
import { fileURLToPath } from 'node:url';

import { accountHintKey, readAccountHint, type AccountHint } from '@baukit/auth-web';
import type { BrowserContext } from '@playwright/test';

import { PRODUCT_NAME } from '../../src/product';

export type StorageState = Awaited<ReturnType<BrowserContext['storageState']>>;

export interface SavedSession {
  readonly account: AccountHint;
  readonly storageState: StorageState;
}

export const JWT = /eyJ[\w-]+\.[\w-]+\.[\w-]+/u;
export const ACCOUNT_KEY = accountHintKey(`${PRODUCT_NAME}:{{ "oidc" if context.auth_oidc else "local-oidc" }}`);

const webPort = process.env['E2E_WEB_PORT'];
const defaultFile =
  webPort === undefined ? 'stack-auth-state.json' : `stack-auth-state-${webPort}.json`;
export const storageStatePath =
  process.env['E2E_STACK_STORAGE_STATE'] ??
  fileURLToPath(new URL(`../../test-results/${defaultFile}`, import.meta.url));

function assertNoToken(place: string, value: string, accessTokens: readonly string[]): void {
  if (JWT.test(value) || accessTokens.some((token) => value.includes(token))) {
    throw new Error(`the browser state leaked a token into ${place}`);
  }
}

/**
 * Reduces a browser state to the HttpOnly session cookie and the account hint, the two things a
 * page needs to start signed in. Returns `undefined` when one of them is missing, as after a
 * sign-out, and throws when a token is anywhere in localStorage or in the result.
 */
export function savedSession(
  state: StorageState,
  accessTokens: readonly string[] = [],
): SavedSession | undefined {
  for (const { origin, localStorage } of state.origins) {
    for (const { name, value } of localStorage) {
      assertNoToken(`localStorage key ${name} of ${origin}`, value, accessTokens);
    }
  }
  const cookies = state.cookies.filter(
    (cookie) => cookie.httpOnly && cookie.name.endsWith('-session'),
  );
  if (cookies.length === 0) return undefined;
  for (const { origin, localStorage } of state.origins) {
    const stored = localStorage.find(({ name }) => name === ACCOUNT_KEY);
    const account = readAccountHint(stored?.value ?? null);
    if (account === undefined) continue;
    const storageState = {
      cookies,
      origins: [{ origin, localStorage: [{ name: ACCOUNT_KEY, value: JSON.stringify(account) }] }],
    };
    assertNoToken('the saved session', JSON.stringify(storageState), accessTokens);
    return { account, storageState };
  }
  return undefined;
}

/** Writes the browser state atomically, readable only by the current user. */
export async function writeSavedSession({ storageState }: SavedSession): Promise<void> {
  await mkdir(dirname(storageStatePath), { recursive: true });
  const tempPath = `${storageStatePath}.${randomUUID()}.tmp`;
  await writeFile(tempPath, `${JSON.stringify(storageState)}\n`, { mode: 0o600 });
  await rename(tempPath, storageStatePath);
}
