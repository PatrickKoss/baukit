import { expect, type BrowserContext, type Locator, type Page } from '@playwright/test';
import {
  createKeycloakTestUser,
  signInWithKeycloak,
  type KeycloakTestUser,
} from '@baukit/auth-node/keycloak-testing';

import { stack } from './keycloak';
import { tokenPlaces, type StoredEntry } from './stored-tokens';

export const apiUrl = process.env['E2E_API_URL'] ?? 'http://localhost:{{ context.api_host_port }}';
export const refreshUrl = `${apiUrl}/auth/session/refresh`;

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

/**
 * Everything the page persisted in Web Storage and IndexedDB. An entry can hold
 * a token, so pass the list to `expectNoToken` and never to `expect`.
 */
export function persistedBrowserState(page: Page): Promise<StoredEntry[]> {
  return page.evaluate(async () => {
    const settled = <T>(request: IDBRequest<T>, action: string) =>
      new Promise<T>((resolve, reject) => {
        request.onsuccess = () => {
          resolve(request.result);
        };
        request.onerror = () => {
          reject(new Error(`could not ${action}: ${request.error?.name ?? 'unknown error'}`));
        };
      });
    const textOf = (value: unknown, seen = new Set<unknown>()): string => {
      if (typeof value !== 'object' || value === null) return String(value);
      if (seen.has(value)) return '';
      seen.add(value);
      if (value instanceof ArrayBuffer || ArrayBuffer.isView(value)) {
        return new TextDecoder().decode(value);
      }
      const parts =
        value instanceof Map || value instanceof Set ? [...value.entries()] : Object.entries(value);
      return parts
        .flat()
        .map((part) => textOf(part, seen))
        .join('\n');
    };
    const webStorage = (kind: string, store: Storage) =>
      Array.from({ length: store.length }, (_, index): StoredEntry => {
        const key = store.key(index) ?? '';
        return { place: [kind, key], text: store.getItem(key) ?? '' };
      });
    const entries = [
      ...webStorage('localStorage', localStorage),
      ...webStorage('sessionStorage', sessionStorage),
    ];
    for (const { name } of await indexedDB.databases()) {
      if (name === undefined) continue;
      entries.push({ place: ['indexedDB', name], text: '' });
      const database = await settled(indexedDB.open(name), 'open a database');
      for (const storeName of Array.from(database.objectStoreNames)) {
        entries.push({ place: ['indexedDB', name, storeName], text: '' });
        const store = database.transaction(storeName, 'readonly').objectStore(storeName);
        const [keys, values] = await Promise.all([
          settled(store.getAllKeys(), 'read the keys of an object store'),
          settled(store.getAll(), 'read an object store'),
        ]);
        keys.forEach((key, index) => {
          entries.push({
            place: ['indexedDB', name, storeName, textOf(key)],
            text: textOf(values[index]),
          });
        });
      }
      database.close();
    }
    return entries;
  });
}

/** Fails with the places that hold a token, never with a token or a stored value. */
export function expectNoToken(
  state: readonly StoredEntry[],
  accessTokens: readonly string[],
): void {
  expect(tokenPlaces(state, accessTokens), 'places in browser storage with a token').toEqual([]);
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
        const kind = body.reason instanceof Error ? body.reason.name : 'unknown error';
        throw new Error(`could not read a browser session response: ${kind}`);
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
