import { describe, expect, it, vi } from 'vitest';

import {
  DELETE_PROFILE_HREF,
  rememberSignInReturn,
  takeSignInReturn,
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
    rememberSignInReturn(() => storage, DELETE_PROFILE_HREF);
    expect(takeSignInReturn(() => storage)).toBe(DELETE_PROFILE_HREF);
    expect(takeSignInReturn(() => storage)).toBeNull();
  });

  it('does not return anywhere when sign-in started elsewhere', () => {
    expect(takeSignInReturn(() => memoryStorage())).toBeNull();
  });

  it.each([
    'https://evil.example',
    '//evil.example',
    '/\\evil.example',
    '/%2Fevil.example',
    'javascript:alert(1)',
  ])('does not return to the stored value %s', (stored) => {
    const storage = memoryStorage();
    vi.spyOn(storage, 'getItem').mockReturnValue(stored);
    expect(takeSignInReturn(() => storage)).toBeNull();
  });

  it('tolerates blocked storage', () => {
    expect(() => {
      rememberSignInReturn(blockedStorage, DELETE_PROFILE_HREF);
    }).not.toThrow();
    expect(takeSignInReturn(blockedStorage)).toBeNull();
  });
});
