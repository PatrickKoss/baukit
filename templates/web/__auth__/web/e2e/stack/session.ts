import { randomUUID } from 'node:crypto';
import { mkdir, rename, writeFile } from 'node:fs/promises';
import { dirname } from 'node:path';
import { fileURLToPath } from 'node:url';

import { expect, type BrowserContext, type Locator, type Page } from '@playwright/test';
import {
  createKeycloakTestUser,
  signInWithKeycloak,
  type KeycloakTestUser,
} from '@baukit/auth-node/keycloak-testing';

import { stack } from './keycloak';

export const apiUrl = process.env['E2E_API_URL'] ?? 'http://localhost:{{ context.api_host_port }}';
export const refreshUrl = `${apiUrl}/auth/session/refresh`;
const defaultStorageStateFile =
  process.env['E2E_WEB_PORT'] === undefined
    ? 'stack-auth-state.json'
    : `stack-auth-state-${process.env['E2E_WEB_PORT']}.json`;
export const storageStatePath =
  process.env['E2E_STACK_STORAGE_STATE'] ??
  fileURLToPath(new URL(`../../test-results/${defaultStorageStateFile}`, import.meta.url));
const JWT = /eyJ[\w-]+\.[\w-]+\.[\w-]+/u;

type StorageState = Awaited<ReturnType<BrowserContext['storageState']>>;

export function signedIn(page: Page, user: KeycloakTestUser): Locator {
  return page.getByText(`Signed in as ${user.subject}`);
}

export function signInButton(page: Page): Locator {
  return page.getByRole('button', { name: /^Sign in with / });
}

/** Signs a new Keycloak user in through the UI and returns them. */
export async function signInNewUser(page: Page): Promise<KeycloakTestUser> {
  const user = await createKeycloakTestUser(stack);
  await page.goto('/');
  await signInButton(page).click();
  await signInWithKeycloak(page, user, stack);
  await expect(signedIn(page, user)).toBeVisible();
  return user;
}

/** Everything the page persisted in Web Storage and IndexedDB, as one string. */
export function persistedBrowserState(page: Page): Promise<string> {
  return page.evaluate(async () => {
    const storage = (store: Storage) =>
      Array.from({ length: store.length }, (_, index) => {
        const key = store.key(index) ?? '';
        return `${key}=${store.getItem(key) ?? ''}`;
      });
    const readStore = (database: IDBDatabase, name: string) =>
      new Promise<unknown[]>((resolve, reject) => {
        const request = database.transaction(name, 'readonly').objectStore(name).getAll();
        request.onsuccess = () => {
          resolve(request.result);
        };
        request.onerror = () => {
          reject(request.error ?? new Error(`could not read ${name}`));
        };
      });
    const openDatabase = (name: string) =>
      new Promise<IDBDatabase>((resolve, reject) => {
        const request = indexedDB.open(name);
        request.onsuccess = () => {
          resolve(request.result);
        };
        request.onerror = () => {
          reject(request.error ?? new Error(`could not open ${name}`));
        };
      });
    const records: unknown[] = [];
    for (const info of await indexedDB.databases()) {
      if (info.name === undefined) continue;
      const database = await openDatabase(info.name);
      for (const store of Array.from(database.objectStoreNames)) {
        records.push(info.name, store, await readStore(database, store));
      }
      database.close();
    }
    return JSON.stringify([storage(localStorage), storage(sessionStorage), records]);
  });
}

export function expectNoToken(state: string, accessTokens: readonly string[]): void {
  expect(state).not.toMatch(JWT);
  for (const token of accessTokens) {
    expect(state).not.toContain(token);
  }
}

const ISSUING_ROUTES = ['exchange', 'refresh'].map((route) => `${apiUrl}/auth/session/${route}`);

function accessTokenOf(body: unknown): string | undefined {
  return typeof body === 'object' &&
    body !== null &&
    'accessToken' in body &&
    typeof body.accessToken === 'string'
    ? body.accessToken
    : undefined;
}

/** Records every access token the browser session routes hand out in this context. */
export function recordIssuedTokens(context: BrowserContext): () => Promise<string[]> {
  const bodies: Promise<PromiseSettledResult<unknown>>[] = [];
  context.on('response', (response) => {
    if (ISSUING_ROUTES.includes(response.url()) && response.ok()) {
      bodies.push(
        response.json().then(
          (value: unknown) => ({ status: 'fulfilled', value }) as const,
          (reason: unknown) => ({ status: 'rejected', reason }) as const,
        ),
      );
    }
  });
  return async () =>
    (await Promise.all(bodies)).map((body) => {
      if (body.status === 'rejected') {
        throw new Error('could not read a browser session response', { cause: body.reason });
      }
      const token = accessTokenOf(body.value);
      if (token === undefined) {
        throw new Error('a browser session response carried no access token');
      }
      return token;
    });
}

/** True once another tab holds the refresh lock and this one waits for it. */
export function waitsForRefreshLock(page: Page): Promise<boolean> {
  return page.evaluate(async () => {
    const state = await navigator.locks.query();
    return (state.pending ?? []).some((lock) => lock.name?.endsWith(':refresh') === true);
  });
}

/** Verifies `storageState.origins` holds no token and returns only HttpOnly session cookies. */
function assertCookieOnlyStorageState(
  state: StorageState,
  accessTokens: readonly string[],
): StorageState {
  for (const origin of state.origins) {
    for (const entry of origin.localStorage) {
      if (JWT.test(entry.value) || accessTokens.some((token) => entry.value.includes(token))) {
        throw new Error(
          `storageState origin ${origin.origin} leaked a token into localStorage key ${entry.name}`,
        );
      }
    }
  }
  const sessionCookies = state.cookies.filter(
    (cookie) => cookie.httpOnly && cookie.name.endsWith('-session'),
  );
  if (sessionCookies.length === 0) {
    throw new Error('storageState captured no HttpOnly session cookie');
  }
  return { cookies: sessionCookies, origins: [] };
}

/** Persists a validated cookie-only storage state atomically for authenticated stack projects. */
export async function writeCookieOnlyStorageState(
  state: StorageState,
  accessTokens: readonly string[],
): Promise<void> {
  const cookieOnly = assertCookieOnlyStorageState(state, accessTokens);
  const directory = dirname(storageStatePath);
  await mkdir(directory, { recursive: true });
  const tempPath = `${storageStatePath}.${randomUUID()}.tmp`;
  await writeFile(tempPath, `${JSON.stringify(cookieOnly)}\n`, { mode: 0o600 });
  await rename(tempPath, storageStatePath);
}

/** Obtains a fresh access token from the context's HttpOnly session cookie and persists rotation. */
export async function refreshSessionAccessToken(
  context: BrowserContext,
  origin: string,
): Promise<string> {
  const response = await context.request.post(refreshUrl, {
    headers: { Origin: origin, 'X-Baukit-Session': '1' },
  });
  expect(response.status()).toBe(200);
  const body: unknown = await response.json();
  const token = accessTokenOf(body);
  if (token === undefined) {
    throw new Error('the session refresh carried no access token');
  }
  const cookies = await context.cookies(apiUrl);
  await writeCookieOnlyStorageState({ cookies, origins: [] }, [token]);
  return token;
}
