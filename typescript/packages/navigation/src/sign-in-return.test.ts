import { describe, expect, it } from 'vitest';

import { createRouteGuard, createSignInReturn } from './index.js';

const KEY = 'product.return-route';
const parse = createRouteGuard(['/', '/budgets'], { keepQuery: { '/budgets': ['budgetId'] } });

function pageStorage(): { readonly values: Map<string, string>; readonly storage: () => Storage } {
  const values = new Map<string, string>();
  const storage: Storage = {
    get length() {
      return values.size;
    },
    clear: () => {
      values.clear();
    },
    key: (index) => [...values.keys()][index] ?? null,
    getItem: (key) => values.get(key) ?? null,
    setItem: (key, value) => {
      values.set(key, value);
    },
    removeItem: (key) => {
      values.delete(key);
    },
  };
  return { values, storage: () => storage };
}

describe('createSignInReturn', () => {
  it('stores the route with its named parameters and returns it once', () => {
    const { values, storage } = pageStorage();
    const page = createSignInReturn({ key: KEY, storage, parse });
    page.remember('/budgets?code=one-time&budgetId=a%26b#top');
    expect([...values]).toEqual([[KEY, '/budgets?budgetId=a%26b']]);
    expect(page.take()).toBe('/budgets?budgetId=a%26b');
    expect(values.size).toBe(0);
    expect(page.take()).toBeNull();
  });

  it.each([undefined, null, '//evil.test', '/missing'])('forgets the route for %s', (value) => {
    const { storage } = pageStorage();
    const page = createSignInReturn({ key: KEY, storage, parse });
    page.remember('/budgets');
    page.remember(value);
    expect(page.take()).toBeNull();
  });

  it.each([
    ['/budgets?budgetId=7&owner=ann', '/budgets?budgetId=7'],
    ['https://evil.test', null],
    ['/\\evil.test', null],
  ])('checks the stored value %s again', (stored, route) => {
    const { values, storage } = pageStorage();
    values.set(KEY, stored);
    expect(createSignInReturn({ key: KEY, storage, parse }).take()).toBe(route);
  });

  it('goes on without a route in a browser that blocks storage', () => {
    const page = createSignInReturn({
      key: KEY,
      storage: () => {
        throw new DOMException('blocked', 'SecurityError');
      },
      parse,
    });
    expect(() => {
      page.remember('/budgets');
    }).not.toThrow();
    expect(page.take()).toBeNull();
  });
});
