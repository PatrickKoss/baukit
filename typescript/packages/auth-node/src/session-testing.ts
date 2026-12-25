import { isRecord } from '@baukit/type-guards';

const JWT = /eyJ[\w-]+\.[\w-]+\.[\w-]+/u;
const HIDDEN_NAME = '(name holds a token)';

/** One name the browser stores, such as a key, and the text stored under it. */
export interface StoredEntry {
  /** The kind of storage, then the names that lead to the entry. The last one is its own. */
  readonly place: readonly [kind: string, ...names: string[]];
  readonly text: string;
}

/** The part of a Playwright `Page` that {@link expectNoStoredToken} uses. */
export interface StoragePage {
  evaluate(read: () => Promise<StoredEntry[]>): Promise<StoredEntry[]>;
}

/** The part of a Playwright `Response` that {@link recordIssuedTokens} uses. */
export interface SessionResponse {
  url(): string;
  ok(): boolean;
  json(): Promise<unknown>;
}

/** The part of a Playwright `BrowserContext` that {@link recordIssuedTokens} uses. */
export interface SessionContext {
  on(event: 'response', listener: (response: SessionResponse) => void): unknown;
}

/** What Playwright's `context.storageState()` returns and the `storageState` option takes. */
export interface BrowserState<TCookie> {
  readonly cookies: TCookie[];
  readonly origins: {
    origin: string;
    localStorage: { name: string; value: string }[];
  }[];
}

/** Runs inside the page, so it can use nothing from this module. */
async function readStoredEntries(): Promise<StoredEntry[]> {
  const settled = <T>(request: IDBRequest<T>, action: string): Promise<T> =>
    new Promise((resolve, reject) => {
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
  const webStorage = (kind: string, store: Storage): StoredEntry[] =>
    Array.from({ length: store.length }, (_, index) => {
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
}

function tokenPlaces(entries: readonly StoredEntry[], tokens: readonly string[]): string[] {
  const holdsToken = (text: string): boolean =>
    JWT.test(text) || tokens.some((token) => text.includes(token));
  return entries
    .filter(({ place, text }) => holdsToken(place.at(-1) ?? '') || holdsToken(text))
    .map(({ place }) => place.map((name) => (holdsToken(name) ? HIDDEN_NAME : name)).join(' > '));
}

/**
 * Fails when `localStorage`, `sessionStorage` or IndexedDB of the page's origin holds a JWT or one of
 * the `issued` tokens. The error names each place and never shows a token or a stored value.
 */
export async function expectNoStoredToken(
  page: StoragePage,
  issued: readonly string[] = [],
): Promise<void> {
  const places = tokenPlaces(await page.evaluate(readStoredEntries), issued);
  if (places.length > 0) {
    throw new Error(`The browser stores a sign-in token in:\n${places.join('\n')}`);
  }
}

async function issuedToken(response: SessionResponse): Promise<string> {
  const [read] = await Promise.allSettled([response.json()]);
  if (read.status === 'rejected') {
    const kind = read.reason instanceof Error ? read.reason.name : 'unknown error';
    throw new Error(`could not read a browser session response: ${kind}`);
  }
  const token = isRecord(read.value) ? read.value['accessToken'] : undefined;
  if (typeof token !== 'string') {
    throw new Error('a browser session response carried no access token');
  }
  return token;
}

/**
 * Records every access token that the browser session routes of the API at `apiUrl` hand out in this
 * context from now on. Call the result to read them.
 */
export function recordIssuedTokens(
  context: SessionContext,
  apiUrl: string,
): () => Promise<string[]> {
  const issuingRoutes = ['exchange', 'refresh'].map((route) => `${apiUrl}/auth/session/${route}`);
  const tokens: Promise<PromiseSettledResult<string>[]>[] = [];
  context.on('response', (response) => {
    if (issuingRoutes.includes(response.url()) && response.ok()) {
      tokens.push(Promise.allSettled([issuedToken(response)]));
    }
  });
  return async () =>
    (await Promise.all(tokens)).flat().map((token) => {
      if (token.status === 'rejected') throw token.reason;
      return token.value;
    });
}

/**
 * Keeps the cookies and the account hint of a signed-in browser and drops everything else the page
 * stored. Use each result for one test: a page load replaces the session cookie, and the API ends the
 * session when an old cookie comes back.
 */
export function savedSession<TCookie>(
  state: BrowserState<TCookie>,
  accountHintKey: string,
): BrowserState<TCookie> {
  const origins = state.origins
    .map(({ origin, localStorage }) => ({
      origin,
      localStorage: localStorage.filter(({ name }) => name === accountHintKey),
    }))
    .filter(({ localStorage }) => localStorage.length > 0);
  if (origins.length === 0) {
    throw new Error(`The browser holds no account hint under ${accountHintKey}.`);
  }
  return { cookies: state.cookies, origins };
}
