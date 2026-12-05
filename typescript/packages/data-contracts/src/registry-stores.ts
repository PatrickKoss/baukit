import { PersistenceIdentityMismatchError } from './identity-error.js';
import { withWebLock, type ScopedPersistenceRegistryStore } from './identity.js';
import type { WebStorageLike } from './web-storage.js';

/** Keeps the registry in one Web Storage item and updates it under a Web Lock. */
export class WebStorageScopedPersistenceRegistryStore implements ScopedPersistenceRegistryStore {
  readonly #storage: () => Pick<WebStorageLike, 'getItem' | 'setItem'>;
  readonly #key: string;

  /** `storage` is a function because reading `localStorage` can throw. */
  public constructor(storage: () => Pick<WebStorageLike, 'getItem' | 'setItem'>, key: string) {
    this.#storage = storage;
    this.#key = key;
  }

  public async read(): Promise<string | null> {
    return Promise.resolve(this.#storage().getItem(this.#key));
  }

  public async write(serialized: string): Promise<void> {
    this.#storage().setItem(this.#key, serialized);
    return Promise.resolve();
  }

  public async compareAndSet(expected: string | null, next: string): Promise<boolean> {
    const storage = this.#storage();
    if (storage.getItem(this.#key) !== expected) return Promise.resolve(false);
    storage.setItem(this.#key, next);
    return Promise.resolve(true);
  }

  public withLock<TResult>(operation: () => Promise<TResult>): Promise<TResult> {
    return withWebLock(this.#key, operation);
  }
}

/** The part of `expo-secure-store` the registry uses. */
export interface SecureItemStore {
  readonly getItemAsync: (key: string) => Promise<string | null>;
  readonly setItemAsync: (key: string, value: string) => Promise<void>;
  readonly deleteItemAsync: (key: string) => Promise<void>;
}

/** SecureStore warns above 2048 bytes per item; 500 UTF-16 units stay below it for any text. */
const CHUNK_LENGTH = 500;

/** Splits the registry across items, so it can outgrow one SecureStore item. */
export class SecureStoreScopedPersistenceRegistryStore implements ScopedPersistenceRegistryStore {
  readonly #items: SecureItemStore;
  readonly #key: string;

  public constructor(items: SecureItemStore, key: string) {
    this.#items = items;
    this.#key = key;
  }

  public async read(): Promise<string | null> {
    const count = await this.#items.getItemAsync(this.#countKey());
    if (count === null) return this.#items.getItemAsync(this.#key);
    const chunks: string[] = [];
    for (let index = 0; index < Number(count); index += 1) {
      const chunk = await this.#items.getItemAsync(this.#chunkKey(index));
      if (chunk === null) throw new PersistenceIdentityMismatchError();
      chunks.push(chunk);
    }
    return chunks.join('');
  }

  public async write(serialized: string): Promise<void> {
    const previous = Number((await this.#items.getItemAsync(this.#countKey())) ?? '0');
    const chunks = split(serialized);
    for (const [index, value] of chunks.entries()) {
      await this.#items.setItemAsync(this.#chunkKey(index), value);
    }
    await this.#items.setItemAsync(this.#countKey(), String(chunks.length));
    for (let index = chunks.length; index < previous; index += 1) {
      await this.#items.deleteItemAsync(this.#chunkKey(index));
    }
    await this.#items.deleteItemAsync(this.#key);
  }

  #countKey(): string {
    return `${this.#key}.chunks`;
  }

  #chunkKey(index: number): string {
    return `${this.#key}.${String(index)}`;
  }
}

function split(serialized: string): string[] {
  const chunks: string[] = [];
  let start = 0;
  while (start < serialized.length) {
    let end = Math.min(start + CHUNK_LENGTH, serialized.length);
    if (end < serialized.length && isHighSurrogate(serialized.charCodeAt(end - 1))) end -= 1;
    chunks.push(serialized.slice(start, end));
    start = end;
  }
  return chunks.length === 0 ? [''] : chunks;
}

function isHighSurrogate(unit: number): boolean {
  return unit >= 0xd800 && unit <= 0xdbff;
}
