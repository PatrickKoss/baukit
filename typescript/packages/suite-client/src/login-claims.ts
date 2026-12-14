const KEY_PREFIX = 'suite.login.';

/** Allows one automatic sign-in per request, so a sign-in that returns without a session stops. */
export interface SuiteLoginClaims {
  /** Returns `false` when this request already started a sign-in. */
  claim(request: string): boolean;
  /** Allows the next automatic sign-in, after a sign-in succeeded or the user asked for a retry. */
  clear(request: string): void;
}

/** Pass `sessionStorage` on web: the guard has to survive the redirect to the identity provider. */
export function createSuiteLoginClaims(
  storage: Pick<Storage, 'getItem' | 'setItem' | 'removeItem'>,
): SuiteLoginClaims {
  return {
    claim(request) {
      const key = `${KEY_PREFIX}${request}`;
      if (storage.getItem(key) !== null) return false;
      storage.setItem(key, 'started');
      return true;
    },
    clear(request) {
      storage.removeItem(`${KEY_PREFIX}${request}`);
    },
  };
}

export function createDefaultLoginClaims(platform: 'web' | 'native'): SuiteLoginClaims {
  if (platform === 'web') {
    return createSuiteLoginClaims({
      getItem: (key) => globalThis.sessionStorage.getItem(key),
      setItem: (key, value) => {
        globalThis.sessionStorage.setItem(key, value);
      },
      removeItem: (key) => {
        globalThis.sessionStorage.removeItem(key);
      },
    });
  }
  const started = new Map<string, string>();
  return createSuiteLoginClaims({
    getItem: (key) => started.get(key) ?? null,
    setItem: (key, value) => {
      started.set(key, value);
    },
    removeItem: (key) => {
      started.delete(key);
    },
  });
}
