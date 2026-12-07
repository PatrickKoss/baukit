import type { AnalyticsStorage } from './types.js';

export interface AnalyticsStorageKeys {
  readonly consent: string;
  readonly anonymousId: string;
  readonly userId: string;
  readonly aliasedUserId: string;
  readonly owedReset: string;
}

/** Keys `AnalyticsClient` reads and writes for a `storageKeyPrefix`. */
export function analyticsStorageKeys(prefix: string): AnalyticsStorageKeys {
  return {
    consent: `${prefix}:consent`,
    anonymousId: `${prefix}:anonymous-id`,
    userId: `${prefix}:user-id`,
    aliasedUserId: `${prefix}:aliased-user-id`,
    owedReset: `${prefix}:owed-reset`,
  };
}

/** Every key but consent, for storage that persists the identity and asks for consent itself. */
export function analyticsIdentityKeys(prefix: string): readonly string[] {
  const keys = analyticsStorageKeys(prefix);
  return [keys.anonymousId, keys.userId, keys.aliasedUserId, keys.owedReset];
}

/** Small dependency-free storage useful as the default and in tests. */
export class InMemoryAnalyticsStorage implements AnalyticsStorage {
  readonly #values = new Map<string, string>();

  public constructor(initialValues: Readonly<Record<string, string>> = {}) {
    for (const [key, value] of Object.entries(initialValues)) {
      this.#values.set(key, value);
    }
  }

  public getItem(key: string): string | undefined {
    return this.#values.get(key);
  }

  public setItem(key: string, value: string): void {
    this.#values.set(key, value);
  }

  public removeItem(key: string): void {
    this.#values.delete(key);
  }

  public snapshot(): Readonly<Record<string, string>> {
    return Object.fromEntries(this.#values);
  }
}

/** Storage whose failures become warnings, so they never reach application code. */
export class GuardedStorage {
  readonly #storage: AnalyticsStorage;
  readonly #warn: (message: string) => void;

  public constructor(storage: AnalyticsStorage, warn: (message: string) => void) {
    this.#storage = storage;
    this.#warn = warn;
  }

  public read(key: string): string | undefined {
    try {
      return this.#storage.getItem(key);
    } catch {
      this.#warn(`Analytics storage read failed for "${key}"; using a privacy-safe default.`);
      return undefined;
    }
  }

  public write(key: string, value: string): void {
    try {
      this.#storage.setItem(key, value);
    } catch {
      this.#warn(`Analytics storage write failed for "${key}".`);
    }
  }

  public remove(key: string): void {
    try {
      this.#storage.removeItem(key);
    } catch {
      this.#warn(`Analytics storage removal failed for "${key}".`);
    }
  }
}
