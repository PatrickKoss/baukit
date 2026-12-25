/** `localStorage`, `sessionStorage` or a fake of them. */
export interface ListedWebStorage {
  readonly length: number;
  key(index: number): string | null;
  getItem(key: string): string | null;
}

/** `AsyncStorage` or a fake of it. */
export interface ListedAsyncStorage {
  getAllKeys(): Promise<readonly string[]>;
  getItem(key: string): Promise<string | null>;
}

/** A `Map`, or rows as pairs of a key and a value. Values that are no strings count as JSON. */
export type ListedEntries = Iterable<readonly [key: string, value: unknown]>;

export type ListedStore = ListedWebStorage | ListedAsyncStorage | ListedEntries;

export interface AccountLeftoverOptions {
  /** Every place where the app keeps data, under the name that a finding shows. */
  readonly stores: Readonly<Record<string, ListedStore>>;
  /** The profile ID, the sign-in subject and any other value that names the erased account. */
  readonly account: readonly string[];
  /** The keys that belong to the device and may stay. */
  readonly deviceKeys?: readonly (string | RegExp)[];
}

/**
 * - `account_in_key` and `account_in_value`: the entry names the erased account.
 * - `unknown_key`: the key is in no list of device keys, so nobody decided that it may stay.
 */
export type AccountLeftoverReason = 'account_in_key' | 'account_in_value' | 'unknown_key';

export interface AccountLeftover {
  readonly store: string;
  readonly key: string;
  readonly reason: AccountLeftoverReason;
}

/**
 * Lists what an erased account left on the device. Run it in a test after the erasure and expect an
 * empty list. It finds an account as plain text, URL-encoded, escaped in JSON and as hex. A digest of
 * the account or a key without an owner shows up as `unknown_key`.
 */
export async function accountLeftovers(
  options: AccountLeftoverOptions,
): Promise<readonly AccountLeftover[]> {
  const names = options.account.flatMap(spellings);
  if (names.length === 0) throw new TypeError('accountLeftovers needs a value of the account.');
  const deviceKeys = options.deviceKeys ?? [];
  const leftovers: AccountLeftover[] = [];
  for (const [store, listed] of Object.entries(options.stores)) {
    for (const [key, value] of await entriesOf(listed)) {
      const reason = leftoverReason(key, value, names, deviceKeys);
      if (reason !== undefined) leftovers.push({ store, key, reason });
    }
  }
  return leftovers;
}

function leftoverReason(
  key: string,
  value: string,
  names: readonly string[],
  deviceKeys: readonly (string | RegExp)[],
): AccountLeftoverReason | undefined {
  if (names.some((name) => key.includes(name))) return 'account_in_key';
  if (names.some((name) => value.includes(name))) return 'account_in_value';
  const isAllowed = deviceKeys.some((allowed) =>
    typeof allowed === 'string' ? allowed === key : key.search(allowed) !== -1,
  );
  return isAllowed ? undefined : 'unknown_key';
}

function spellings(name: string): readonly string[] {
  if (name.trim() === '')
    throw new TypeError('accountLeftovers got an empty value of the account.');
  const bytes = new TextEncoder().encode(name);
  const hex = Array.from(bytes, (byte) => byte.toString(16).padStart(2, '0')).join('');
  return [name, encodeURIComponent(name), JSON.stringify(name).slice(1, -1), hex];
}

async function entriesOf(store: ListedStore): Promise<readonly (readonly [string, string])[]> {
  if (Symbol.iterator in store) return Array.from(store, ([key, value]) => [key, textOf(value)]);
  const keys = 'getAllKeys' in store ? await store.getAllKeys() : webStorageKeys(store);
  return Promise.all(keys.map(async (key) => [key, (await store.getItem(key)) ?? ''] as const));
}

function webStorageKeys(storage: ListedWebStorage): readonly string[] {
  return Array.from({ length: storage.length }, (_, index) => storage.key(index) ?? '');
}

function textOf(value: unknown): string {
  return typeof value === 'string' ? value : JSON.stringify(value ?? null);
}
