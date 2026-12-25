import type { BrowserContext, Page } from '@playwright/test';
import { IDBFactory } from 'fake-indexeddb';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import {
  expectNoStoredToken,
  recordIssuedTokens,
  savedSession,
  type SessionContext,
  type SessionResponse,
  type StoragePage,
} from './session-testing.js';

const jwt = ['header', 'payload', 'signature']
  .map((part) => Buffer.from(JSON.stringify({ part })).toString('base64url'))
  .join('.');
const opaque = ['made', 'up', 'opaque'].join('~');
const API = 'http://localhost:8080';

const page: StoragePage = { evaluate: (read) => read() };

class MemoryStorage implements Storage {
  [name: string]: unknown;
  private readonly entries = new Map<string, string>();
  public get length(): number {
    return this.entries.size;
  }
  public key(index: number): string | null {
    return [...this.entries.keys()][index] ?? null;
  }
  public getItem(key: string): string | null {
    return this.entries.get(key) ?? null;
  }
  public setItem(key: string, value: string): void {
    this.entries.set(key, value);
  }
  public removeItem(key: string): void {
    this.entries.delete(key);
  }
  public clear(): void {
    this.entries.clear();
  }
}

function storeRecords(database: string, store: string, records: [string, unknown][]) {
  return new Promise<void>((resolve, reject) => {
    const request = indexedDB.open(database, 1);
    request.onupgradeneeded = () => {
      const objects = request.result.createObjectStore(store);
      for (const [key, value] of records) objects.put(value, key);
    };
    request.onsuccess = () => {
      request.result.close();
      resolve();
    };
    request.onerror = () => {
      reject(new Error('could not store the records'));
    };
  });
}

async function placesOf(issued: readonly string[] = []): Promise<string[]> {
  const report = await expectNoStoredToken(page, issued).then(
    () => '',
    (error: unknown) => (error instanceof Error ? error.message : String(error)),
  );
  for (const hidden of [jwt, opaque, 'private-value']) expect(report).not.toContain(hidden);
  return report.split('\n').slice(1);
}

beforeEach(() => {
  vi.stubGlobal('localStorage', new MemoryStorage());
  vi.stubGlobal('sessionStorage', new MemoryStorage());
  vi.stubGlobal('indexedDB', new IDBFactory());
});

afterEach(() => {
  vi.unstubAllGlobals();
});

describe('expectNoStoredToken', () => {
  it('accepts a browser that stores no token', async () => {
    localStorage.setItem('account', 'user-1');
    await storeRecords('app', 'items', [['1', { name: 'milk' }]]);
    await expect(expectNoStoredToken(page, [opaque])).resolves.toBeUndefined();
  });

  it('names the places in web storage without their values', async () => {
    localStorage.setItem('session', `private-value ${jwt}`);
    localStorage.setItem('theme', 'dark');
    sessionStorage.setItem(`flow:${jwt}`, 'private-value');
    expect(await placesOf()).toEqual([
      'localStorage > session',
      'sessionStorage > (name holds a token)',
    ]);
  });

  it('finds a token in nested values, maps, bytes and keys of IndexedDB', async () => {
    await storeRecords('app', 'records', [
      ['in-bytes', new TextEncoder().encode(jwt)],
      ['in-map', new Map([['access', jwt]])],
      ['in-value', { nested: [jwt] }],
      ['without', 'private-value'],
      [jwt, 'private-value'],
    ]);
    expect((await placesOf()).sort()).toEqual([
      'indexedDB > app > records > (name holds a token)',
      'indexedDB > app > records > in-bytes',
      'indexedDB > app > records > in-map',
      'indexedDB > app > records > in-value',
    ]);
  });

  it('finds an issued token that is no JWT', async () => {
    localStorage.setItem('session', `Bearer ${opaque}`);
    expect(await placesOf()).toEqual([]);
    expect(await placesOf([opaque])).toEqual(['localStorage > session']);
  });

  it('reports a database named after a token once, not for each record', async () => {
    await storeRecords(jwt, 'items', [['1', 'milk']]);
    expect(await placesOf()).toEqual(['indexedDB > (name holds a token)']);
  });
});

function fakeContext(): SessionContext & { answer(response: SessionResponse): void } {
  const listeners: ((response: SessionResponse) => void)[] = [];
  return {
    on: (_event, listener) => listeners.push(listener),
    answer(response) {
      for (const listener of listeners) listener(response);
    },
  };
}

function response(path: string, body: () => Promise<unknown>, ok = true): SessionResponse {
  return { url: () => `${API}${path}`, ok: () => ok, json: body };
}

describe('recordIssuedTokens', () => {
  it('collects the tokens of successful exchanges and refreshes', async () => {
    const context = fakeContext();
    const issued = recordIssuedTokens(context, API);
    const answer = (accessToken: string) => () => Promise.resolve({ accessToken });
    context.answer(response('/auth/session/exchange', answer('one')));
    context.answer(response('/auth/session/refresh', answer('refused'), false));
    context.answer(response('/me', answer('other')));
    context.answer(response('/auth/session/refresh', answer('two')));
    await expect(issued()).resolves.toEqual(['one', 'two']);
  });

  it('fails without the body when an answer holds no token or cannot be read', async () => {
    const empty = fakeContext();
    const issuedByEmpty = recordIssuedTokens(empty, API);
    empty.answer(response('/auth/session/refresh', () => Promise.resolve({ token: opaque })));
    await expect(issuedByEmpty()).rejects.toThrow('a browser session response carried no access');

    const broken = fakeContext();
    const issuedByBroken = recordIssuedTokens(broken, API);
    broken.answer(
      response('/auth/session/refresh', () => Promise.reject(new SyntaxError(`bad ${opaque}`))),
    );
    await expect(issuedByBroken()).rejects.toThrow(
      /^could not read a browser session response: SyntaxError$/u,
    );
  });
});

describe('savedSession', () => {
  const cookies = [{ name: 'app-session', value: 'secret' }];

  it('keeps the cookies and the account hint only', () => {
    const hint = { name: 'app:oidc:account', value: '{"subject":"user-1"}' };
    const state = {
      cookies,
      origins: [
        { origin: 'http://localhost:5173', localStorage: [{ name: 'theme', value: 'dark' }, hint] },
        { origin: 'http://localhost:8081', localStorage: [{ name: 'other', value: '1' }] },
      ],
    };
    expect(savedSession(state, 'app:oidc:account')).toEqual({
      cookies,
      origins: [{ origin: 'http://localhost:5173', localStorage: [hint] }],
    });
  });

  it('fails when nobody signed in', () => {
    expect(() => savedSession({ cookies, origins: [] }, 'app:oidc:account')).toThrow(
      'no account hint under app:oidc:account',
    );
  });
});

it('takes what Playwright gives', () => {
  const asPage = (value: Page): StoragePage => value;
  const asContext = (value: BrowserContext): SessionContext => value;
  const asOption = async (
    context: BrowserContext,
  ): Promise<Awaited<ReturnType<BrowserContext['storageState']>>> =>
    savedSession(await context.storageState(), 'app:oidc:account');
  expect([asPage, asContext, asOption]).toHaveLength(3);
});
