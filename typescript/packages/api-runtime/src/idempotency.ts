import { ignoreFailure } from '@baukit/async';
import { CodedError } from '@baukit/type-guards';

import { takeSlotTurn } from './idempotency-turns.js';
import { ApiError, HttpError, type JsonValue } from './index.js';

/** The server rejected the key because its first request is still running. */
export const IDEMPOTENCY_KEY_IN_PROGRESS_CODE = 'idempotency_key_in_progress' as const;

/** The server already used the key for a different request. */
export const IDEMPOTENCY_KEY_REUSED_CODE = 'idempotency_key_reused' as const;

/**
 * Nobody can say any more whether the write with this key happened. A server that still knows the key
 * and no longer has the result answers with this code. `keyFor` rejects with it when the key is older
 * than `ttlMs`.
 */
export const IDEMPOTENCY_KEY_EXPIRED_CODE = 'idempotency_key_expired' as const;

/**
 * Whether `error` says that a write may have happened and that its key is of no more use, from the
 * server or from {@link IdempotencyKeyStore.keyFor}.
 *
 * Do not send the write again on your own. The next send gets a new key and applies the effect once
 * more. Load the server's state or ask the user first.
 */
export function isIdempotencyKeyExpired(error: unknown): boolean {
  return (
    (error instanceof CodedError || isApiError(error)) &&
    error.code === IDEMPOTENCY_KEY_EXPIRED_CODE
  );
}

/**
 * What the client knows about one mutation attempt.
 *
 * `not-committed` means this attempt changed nothing. An earlier or parallel attempt with the same key
 * may still have. `possibly-committed` means the server may have applied the effect. A retry reuses the
 * key after both. `key-refused` means the server holds the key for a different request or no longer has
 * its result, so no retry with it can succeed.
 */
export type MutationAttemptOutcome =
  'committed' | 'not-committed' | 'possibly-committed' | 'key-refused';

/**
 * Accepts `Value` when it serializes to JSON unchanged, including interfaces that have no index
 * signature. Object members may be `undefined`, which JSON omits.
 */
export type JsonCompatible<Value> = { readonly [Key in keyof Value]: JsonMember<Value[Key]> };

type JsonMember<Value> = Value extends undefined | JsonValue
  ? Value
  : Value extends (...args: never[]) => unknown
    ? never
    : JsonCompatible<Value>;

/** One logical write. Two intents with equal fields share a key. */
export interface MutationIntent<Body extends JsonCompatible<Body> = JsonValue> {
  /** The signed-in account, so keys never cross an account switch. */
  readonly account: string;
  /** A stable operation name, such as `createNote`. Include the target ID when there is one. */
  readonly operation: string;
  /** The request body, plus the expected revision for conditional writes. */
  readonly body: Body;
}

/** Classifies a product error, or returns `undefined` to fall back to {@link classifyMutationError}. */
export type MutationErrorClassifier = (error: unknown) => MutationAttemptOutcome | undefined;

/** A key kept for one intent. */
export interface StoredIdempotencyKey {
  readonly key: string;
  readonly createdAtMs: number;
}

/**
 * Where an idempotency key store keeps keys.
 *
 * `slot` is the canonical JSON of the intent. A persistent adapter should store a digest of it,
 * not the text, when request bodies are sensitive.
 */
export interface IdempotencyKeyStorage {
  get(slot: string): StoredIdempotencyKey | null | Promise<StoredIdempotencyKey | null>;
  set(slot: string, value: StoredIdempotencyKey): void | Promise<void>;
  delete(slot: string): void | Promise<void>;
}

/** Options for {@link createIdempotencyKeyStore}. */
export interface IdempotencyKeyStoreOptions {
  /**
   * How long a key is reused. The server has to know the key for longer than this plus the slowest
   * request.
   */
  readonly ttlMs: number;
  /** Clock seam. Defaults to `Date.now`. */
  readonly now?: () => number;
  /**
   * Key factory. Defaults to `crypto.randomUUID`. Required on React Native, which has no global
   * `crypto`: pass `randomUUID` from `expo-crypto`. Without it `keyFor` throws there.
   */
  readonly keyFactory?: () => string;
  /** Key storage. Without it the store keeps keys in memory, and a reload clears them. */
  readonly storage?: IdempotencyKeyStorage;
  /** Classifies the product's own API errors before the Baukit defaults apply. */
  readonly classifyError?: MutationErrorClassifier;
}

/** Keeps one key per account, operation, and body until the effect is committed or the key expires. */
export interface IdempotencyKeyStore {
  /**
   * Returns the live key for the intent, or creates one. Stores that share a storage return one key
   * for the same intent, also from several tabs where the browser has Web Locks.
   *
   * Rejects once with the code `idempotency_key_expired` when the key passed `ttlMs` and no send with
   * it is known to have succeeded. The next call starts a new write. See
   * {@link isIdempotencyKeyExpired}. It rejects also when each send ended with a 4xx, because one send
   * can hide an earlier try of the fetch whose answer was lost.
   */
  keyFor<Body extends JsonCompatible<Body>>(intent: MutationIntent<Body>): Promise<string>;
  /**
   * Reports how the attempt that carried `key` ended. `committed` and `key-refused` drop the key. The
   * other outcomes keep it. A newer key of the same intent is never touched.
   */
  settle<Body extends JsonCompatible<Body>>(
    intent: MutationIntent<Body>,
    key: string,
    outcome: MutationAttemptOutcome,
  ): Promise<void>;
  /** Classifies a failed send with the product classifier, then {@link classifyMutationError}. */
  classifyError(error: unknown): MutationAttemptOutcome;
}

const OK_MIN = 200;
const OK_MAX = 299;
const CLIENT_ERROR_MIN = 400;
const SERVER_ERROR_MIN = 500;
const REQUEST_TIMEOUT = 408;
const TOO_MANY_REQUESTS = 429;

/**
 * Classifies a mutation response status and, when the caller has it, the error code. The code
 * `idempotency_key_in_progress` is `possibly-committed`. `idempotency_key_reused` and
 * `idempotency_key_expired` are `key-refused`. The status does not matter then.
 */
export function classifyMutationStatus(status: number, code?: string): MutationAttemptOutcome {
  if (code === IDEMPOTENCY_KEY_IN_PROGRESS_CODE) {
    return 'possibly-committed';
  }
  if (code === IDEMPOTENCY_KEY_REUSED_CODE || code === IDEMPOTENCY_KEY_EXPIRED_CODE) {
    return 'key-refused';
  }
  if (status >= OK_MIN && status <= OK_MAX) {
    return 'committed';
  }
  if (status === REQUEST_TIMEOUT || status === TOO_MANY_REQUESTS || status >= SERVER_ERROR_MIN) {
    return 'possibly-committed';
  }
  if (status >= CLIENT_ERROR_MIN) {
    return 'not-committed';
  }
  return 'possibly-committed';
}

/**
 * Classifies an error thrown by an `@baukit/api-runtime` fetch.
 *
 * Network errors, aborts, and unknown throws are `possibly-committed`, because the request may
 * have reached the server. API errors go through {@link classifyMutationStatus} with their code.
 */
export function classifyMutationError(error: unknown): MutationAttemptOutcome {
  if (isApiError(error)) {
    return classifyMutationStatus(error.status, error.code);
  }
  if (error instanceof HttpError) {
    return classifyMutationStatus(error.status);
  }
  return 'possibly-committed';
}

function isApiError(error: unknown): error is ApiError {
  return error instanceof ApiError;
}

interface HeldKey {
  readonly loading: Promise<StoredIdempotencyKey>;
  stored?: StoredIdempotencyKey;
}

function memoryStorage(): IdempotencyKeyStorage {
  const saved = new Map<string, StoredIdempotencyKey>();
  return {
    get: (slot) => saved.get(slot) ?? null,
    set: (slot, value) => {
      saved.set(slot, value);
    },
    delete: (slot) => {
      saved.delete(slot);
    },
  };
}

/** Not `createUuid`: its fallback without `crypto` is too weak for a key that must be unique. */
function defaultKeyFactory(): string {
  const runtime: { readonly crypto?: Partial<Crypto> } = globalThis;
  if (runtime.crypto?.randomUUID === undefined) {
    throw new Error(
      'An idempotency key needs crypto.randomUUID, which React Native lacks. Pass `keyFactory: randomUUID` from expo-crypto.',
    );
  }
  return runtime.crypto.randomUUID();
}

/** Creates a key store. */
export function createIdempotencyKeyStore(
  options: IdempotencyKeyStoreOptions,
): IdempotencyKeyStore {
  if (!Number.isFinite(options.ttlMs) || options.ttlMs <= 0) {
    throw new Error('ttlMs must be a finite positive number');
  }
  const now = options.now ?? Date.now;
  const keyFactory = options.keyFactory ?? defaultKeyFactory;
  const storage = options.storage ?? memoryStorage();
  const classifyProductError = options.classifyError ?? (() => undefined);
  const held = new Map<string, HeldKey>();
  const ended = new Set<string>();
  const isLive = (stored: StoredIdempotencyKey) => now() - stored.createdAtMs < options.ttlMs;

  const loadOrCreate = async (
    slot: string,
    expired: StoredIdempotencyKey | undefined,
  ): Promise<StoredIdempotencyKey> => {
    const stored = expired ?? (await storage.get(slot));
    if (stored !== null && !ended.has(stored.key)) {
      if (isLive(stored)) return stored;
      ended.add(stored.key);
      throw new CodedError(IDEMPOTENCY_KEY_EXPIRED_CODE);
    }
    const fresh = { key: keyFactory(), createdAtMs: now() };
    await storage.set(slot, fresh);
    if (stored !== null) ended.delete(stored.key);
    return fresh;
  };

  const load = async (
    slot: string,
    expired?: StoredIdempotencyKey,
  ): Promise<StoredIdempotencyKey> => {
    const entry: HeldKey = { loading: takeSlotTurn(slot, () => loadOrCreate(slot, expired)) };
    held.set(slot, entry);
    try {
      entry.stored = await entry.loading;
      return entry.stored;
    } catch (error) {
      if (held.get(slot) === entry) held.delete(slot);
      throw error;
    }
  };

  const hold = async (slot: string): Promise<StoredIdempotencyKey> => {
    const current = held.get(slot);
    if (current === undefined) return load(slot);
    if (current.stored !== undefined && !isLive(current.stored)) return load(slot, current.stored);
    try {
      return await current.loading;
    } catch (error) {
      if (isIdempotencyKeyExpired(error)) throw error;
      return hold(slot);
    }
  };

  const drop = async (slot: string, key: string): Promise<void> => {
    ended.add(key);
    await takeSlotTurn(slot, async () => {
      const stored = await storage.get(slot);
      if (stored?.key === key) await storage.delete(slot);
    });
    ended.delete(key);
  };

  return {
    async keyFor(intent) {
      return (await hold(intentSlot(intent))).key;
    },
    async settle(intent, key, outcome) {
      if (outcome === 'not-committed' || outcome === 'possibly-committed') return;
      const slot = intentSlot(intent);
      if (held.get(slot)?.stored?.key === key) held.delete(slot);
      await drop(slot, key);
    },
    classifyError(error) {
      return classifyProductError(error) ?? classifyMutationError(error);
    },
  };
}

/**
 * Sends one keyed mutation and settles its key.
 *
 * `send` receives the key to put in the `Idempotency-Key` header. A throw is classified with the
 * store's `classifyError`, settled, and rethrown. The caller gets the answer without waiting until
 * storage deleted the key. A failed deletion goes to the client of `reportIgnoredFailures`.
 */
export async function sendIdempotentMutation<Result, Body extends JsonCompatible<Body> = JsonValue>(
  store: IdempotencyKeyStore,
  intent: MutationIntent<Body>,
  send: (key: string) => Promise<Result>,
): Promise<Result> {
  const key = await store.keyFor(intent);
  const release = (outcome: MutationAttemptOutcome) => {
    void ignoreFailure(
      store.settle(intent, key, outcome),
      'the store never hands out a dropped key again, whether or not storage deletes it',
    );
  };
  let result: Result;
  try {
    result = await send(key);
  } catch (error) {
    release(store.classifyError(error));
    throw error;
  }
  release('committed');
  return result;
}

/**
 * Serializes JSON with object members sorted by key, so equal values give equal text. Members
 * whose value is `undefined` are left out, as `JSON.stringify` leaves them out.
 */
export function canonicalJson<Value extends JsonCompatible<Value>>(value: Value): string {
  return canonicalText(value);
}

function canonicalText(value: unknown): string {
  if (value === undefined) {
    throw new Error('canonical JSON cannot encode undefined');
  }
  if (Array.isArray(value)) {
    return `[${value.map(canonicalItem).join(',')}]`;
  }
  if (value !== null && typeof value === 'object') {
    const members = Object.entries(value)
      .filter(([, member]) => member !== undefined)
      .sort(([left], [right]) => (left < right ? -1 : 1))
      .map(([key, member]) => `${JSON.stringify(key)}:${canonicalText(member)}`);
    return `{${members.join(',')}}`;
  }
  if (typeof value === 'number' && !Number.isFinite(value)) {
    throw new Error('canonical JSON cannot encode a non-finite number');
  }
  return JSON.stringify(value);
}

function canonicalItem(item: unknown): string {
  return item === undefined ? 'null' : canonicalText(item);
}

function intentSlot<Body extends JsonCompatible<Body>>(intent: MutationIntent<Body>): string {
  return canonicalText([intent.account, intent.operation, intent.body]);
}
