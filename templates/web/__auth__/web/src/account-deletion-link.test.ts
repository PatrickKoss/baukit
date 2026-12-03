import { describe, expect, it } from 'vitest';

import {
  DELETE_PROFILE_HREF,
  rememberDeletionReturn,
  takeDeletionReturn,
} from './account-deletion-link';

function memoryStorage(): Storage {
  const values = new Map<string, string>();
  return {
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
}

function blockedStorage(): Storage {
  throw new DOMException('blocked', 'SecurityError');
}

describe('account deletion link', () => {
  it('points at the delete profile page', () => {
    expect(DELETE_PROFILE_HREF).toBe('/?page=delete-profile');
  });

  it('returns to the deletion page once after sign-in', () => {
    const storage = memoryStorage();
    rememberDeletionReturn(() => storage);
    expect(takeDeletionReturn(() => storage)).toBe(true);
    expect(takeDeletionReturn(() => storage)).toBe(false);
  });

  it('does not return anywhere when sign-in started elsewhere', () => {
    expect(takeDeletionReturn(() => memoryStorage())).toBe(false);
  });

  it('tolerates blocked storage', () => {
    expect(() => {
      rememberDeletionReturn(blockedStorage);
    }).not.toThrow();
    expect(takeDeletionReturn(blockedStorage)).toBe(false);
  });
});
