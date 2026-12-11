// @vitest-environment jsdom
import { describe, expect, it, vi } from 'vitest';
import { createFlagStore } from './store.js';

describe('createFlagStore', () => {
  it('serves bootstrapped values and falls back on missing or mistyped flags', () => {
    const store = createFlagStore({ 'new-checkout': true, limit: 5 });
    expect(store.evaluate('new-checkout', false)).toEqual({
      key: 'new-checkout',
      value: true,
      reason: 'CACHED',
    });
    expect(store.evaluate('other', 'x')).toMatchObject({ value: 'x', errorCode: 'FLAG_NOT_FOUND' });
    expect(store.evaluate('limit', true)).toMatchObject({
      value: true,
      errorCode: 'TYPE_MISMATCH',
    });
  });

  it('notifies subscribers when values are replaced', () => {
    const store = createFlagStore();
    const listener = vi.fn();
    const unsubscribe = store.subscribe(listener);
    store.replace({ a: true });
    unsubscribe();
    store.replace({ a: false });
    expect(listener).toHaveBeenCalledOnce();
    expect(store.version()).toBe(2);
    expect(store.evaluate('a', true).value).toBe(false);
  });

  it('writes nothing to browser storage', () => {
    const setItem = vi.spyOn(Storage.prototype, 'setItem');
    const store = createFlagStore({ a: true });
    store.replace({ a: false });
    store.evaluate('a', true);
    expect(setItem).not.toHaveBeenCalled();
  });
});
