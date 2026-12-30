import { ignoreFailure } from '@baukit/async';

import { PersistenceRegistryDamagedError } from './identity-error.js';
import { withWebLock, type ScopedPersistenceRegistryStore } from './identity.js';
import type { WebStorageLike } from './web-storage.js';

/** Where `setAside` keeps a damaged registry. */
function asideKey(key: string): string {
  return `${key}.damaged`;
}

/** Durable text storage of a device. `get` returns `null` when nothing is stored. */
export interface RegistryItemStorage {
  get(key: string): Promise<string | null>;
  set(key: string, value: string): Promise<void>;
  delete?(key: string): Promise<void>;
}

/**
 * Keeps the registry under one key of any key-value storage, such as IndexedDB, and updates it under a Web
 * Lock, or in a queue of this process where the platform has none.
 */
export class KeyValueScopedPersistenceRegistryStore implements ScopedPersistenceRegistryStore {
  readonly #storage: RegistryItemStorage;
  readonly #key: string;

  public constructor(storage: RegistryItemStorage, key: string) {
    this.#storage = storage;
    this.#key = key;
  }

  public read(): Promise<string | null> {
    return this.#storage.get(this.#key);
  }

  public write(serialized: string): Promise<void> {
    return this.#storage.set(this.#key, serialized);
  }

  public withLock<TResult>(operation: () => Promise<TResult>): Promise<TResult> {
    return withWebLock(this.#key, operation);
  }

  public async setAside(): Promise<void> {
    const text = await this.read();
    if (text !== null) await this.#storage.set(asideKey(this.#key), text);
  }

  public async dropAside(): Promise<void> {
    await this.#storage.delete?.(asideKey(this.#key));
  }
}

type WebStorageItems = Pick<WebStorageLike, 'getItem' | 'setItem'> &
  Partial<Pick<WebStorageLike, 'removeItem'>>;

/** Keeps the registry in one Web Storage item and updates it under a Web Lock. */
export class WebStorageScopedPersistenceRegistryStore extends KeyValueScopedPersistenceRegistryStore {
  readonly #storage: () => WebStorageItems;
  readonly #key: string;

  /** `storage` is a function because reading `localStorage` can throw. */
  public constructor(storage: () => WebStorageItems, key: string) {
    super(
      {
        get: async (item) => Promise.resolve(storage().getItem(item)),
        set: async (item, value) => {
          storage().setItem(item, value);
          return Promise.resolve();
        },
        delete: async (item) => {
          storage().removeItem?.(item);
          return Promise.resolve();
        },
      },
      key,
    );
    this.#storage = storage;
    this.#key = key;
  }

  public async compareAndSet(expected: string | null, next: string): Promise<boolean> {
    const storage = this.#storage();
    if (storage.getItem(this.#key) !== expected) return Promise.resolve(false);
    storage.setItem(this.#key, next);
    return Promise.resolve(true);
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

const MISSING_CHUNKS_IN_A_ROW = 5;

const FIRST_SLOT = 'a';
const SECOND_SLOT = 'b';
const POINTER_PATTERN = /^(?:(?<slot>[ab])\.)?(?<count>\d+)$/u;

/** Where one complete registry is stored. Versions up to 0.46 wrote chunks without a slot. */
interface StoredChunks {
  readonly slot: string | undefined;
  readonly count: number;
}

/**
 * Splits the registry across items, so it can outgrow one SecureStore item. A write fills the
 * unused slot and then switches to it with one item, so a crash leaves the old or the new registry.
 */
export class SecureStoreScopedPersistenceRegistryStore implements ScopedPersistenceRegistryStore {
  readonly #items: SecureItemStore;
  readonly #key: string;

  public constructor(items: SecureItemStore, key: string) {
    this.#items = items;
    this.#key = key;
  }

  public async read(): Promise<string | null> {
    const pointer = await this.#items.getItemAsync(this.#pointerKey());
    if (pointer === null) return this.#items.getItemAsync(this.#key);
    const stored = parsePointer(pointer);
    if (stored === undefined) throw new PersistenceRegistryDamagedError();
    const { slot, count } = stored;
    const chunks: string[] = [];
    for (let index = 0; index < count; index += 1) {
      const chunk = await this.#items.getItemAsync(this.#chunkKey(slot, index));
      if (chunk === null) throw new PersistenceRegistryDamagedError();
      chunks.push(chunk);
    }
    return chunks.join('');
  }

  public async write(serialized: string): Promise<void> {
    const pointer = await this.#items.getItemAsync(this.#pointerKey());
    const previous = pointer === null ? undefined : parsePointer(pointer)?.slot;
    const slot = previous === FIRST_SLOT ? SECOND_SLOT : FIRST_SLOT;
    const chunks = split(serialized);
    for (const [index, value] of chunks.entries()) {
      await this.#items.setItemAsync(this.#chunkKey(slot, index), value);
    }
    await this.#items.setItemAsync(this.#pointerKey(), `${slot}.${String(chunks.length)}`);
    await ignoreFailure(
      this.#removeUnused(slot, chunks.length),
      'the new registry is complete, and the next write removes what is left',
    );
  }

  public withLock<TResult>(operation: () => Promise<TResult>): Promise<TResult> {
    return withWebLock(this.#key, operation);
  }

  /** Keeps every item that is left, because a damaged pointer does not say which ones count. */
  public async setAside(): Promise<void> {
    const pointer = await this.#items.getItemAsync(this.#pointerKey());
    const whole = await this.#items.getItemAsync(this.#key);
    const chunks: Record<string, readonly string[]> = {};
    for (const slot of [undefined, FIRST_SLOT, SECOND_SLOT]) {
      chunks[slot ?? 'unnamed'] = await this.#chunksLeft(slot);
    }
    const aside = new SecureStoreScopedPersistenceRegistryStore(this.#items, asideKey(this.#key));
    await aside.write(JSON.stringify({ pointer, whole, chunks }));
  }

  public async dropAside(): Promise<void> {
    const aside = new SecureStoreScopedPersistenceRegistryStore(this.#items, asideKey(this.#key));
    await aside.#removeAll();
  }

  async #removeAll(): Promise<void> {
    await this.#items.deleteItemAsync(this.#pointerKey());
    await this.#removeChunks(FIRST_SLOT, 0);
    await this.#removeChunks(SECOND_SLOT, 0);
    await this.#removeChunks(undefined, 0);
    await this.#items.deleteItemAsync(this.#key);
  }

  /** Reads past a few missing chunks, because one of them can be the damage. */
  async #chunksLeft(slot: string | undefined): Promise<readonly string[]> {
    const chunks: string[] = [];
    let missing = 0;
    for (let index = 0; missing < MISSING_CHUNKS_IN_A_ROW; index += 1) {
      const chunk = await this.#items.getItemAsync(this.#chunkKey(slot, index));
      missing = chunk === null ? missing + 1 : 0;
      if (chunk !== null) chunks.push(chunk);
    }
    return chunks;
  }

  async #removeUnused(slot: string, count: number): Promise<void> {
    await this.#removeChunks(slot, count);
    await this.#removeChunks(slot === FIRST_SLOT ? SECOND_SLOT : FIRST_SLOT, 0);
    await this.#removeChunks(undefined, 0);
    await this.#items.deleteItemAsync(this.#key);
  }

  /** Deletes from the last chunk down, so a crash leaves no gap that hides later chunks. */
  async #removeChunks(slot: string | undefined, from: number): Promise<void> {
    let end = from;
    while ((await this.#items.getItemAsync(this.#chunkKey(slot, end))) !== null) end += 1;
    for (let index = end - 1; index >= from; index -= 1) {
      await this.#items.deleteItemAsync(this.#chunkKey(slot, index));
    }
  }

  #pointerKey(): string {
    return `${this.#key}.chunks`;
  }

  #chunkKey(slot: string | undefined, index: number): string {
    const prefix = slot === undefined ? this.#key : `${this.#key}.${slot}`;
    return `${prefix}.${String(index)}`;
  }
}

function parsePointer(pointer: string): StoredChunks | undefined {
  const groups = POINTER_PATTERN.exec(pointer)?.groups;
  if (groups === undefined) return undefined;
  return { slot: groups['slot'], count: Number(groups['count']) };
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
