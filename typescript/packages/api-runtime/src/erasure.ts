import {
  ApiError,
  NetworkError,
  normalizeResponseError,
  type FetchImplementation,
} from './index.js';
import {
  classifyMutationError,
  createIdempotencyKeyStore,
  type IdempotencyKeyStorage,
} from './idempotency.js';
import { abortableSleep, retryDelay, throwIfAborted } from './retry.js';
import { UnsentError } from './unauthorized.js';

export type ProfileErasureReceipt =
  | { readonly status: 'completed'; readonly operationId: string; readonly completedAt: string }
  | { readonly status: 'pending'; readonly operationId: string | null };

export type ProfileErasureOperation =
  | { readonly status: 'pending' | 'failed'; readonly operationId: string }
  | { readonly status: 'completed'; readonly operationId: string; readonly completedAt?: string };

export interface ProfileErasureRoutes {
  /** HTTP method of the erasure request, such as `DELETE` or `POST`. */
  readonly eraseMethod: string;
  readonly erasePath: string;
  /** Status read path. `{operationId}` is replaced with the encoded operation ID. */
  readonly statusPath: string;
}

/** The template routes: `DELETE /me` and `GET /me/erasures/{operationId}`. */
export const templateProfileErasureRoutes: ProfileErasureRoutes = Object.freeze({
  eraseMethod: 'DELETE',
  erasePath: '/me',
  statusPath: '/me/erasures/{operationId}',
});

export interface ProfileErasureClientOptions {
  readonly fetch: FetchImplementation;
  /** Defaults to `templateProfileErasureRoutes`. */
  readonly routes?: ProfileErasureRoutes;
  readonly account: string;
  /** Durable storage, separate from tokens so a lost response survives a reload. */
  readonly storage: IdempotencyKeyStorage;
  /** Defaults to `crypto.randomUUID`. On React Native pass `randomUUID` from `expo-crypto`. */
  readonly keyFactory?: () => string;
}

export interface ProfileErasurePollingOptions {
  readonly signal?: AbortSignal;
  /** Total status reads. Defaults to 8. A still-pending operation is returned at the limit. */
  readonly maxAttempts?: number;
  readonly initialDelayMs?: number;
  readonly maxDelayMs?: number;
  /** For a press on "Check again". Only the first read passes the hold after network failures. */
  readonly passNetworkHold?: boolean;
}

export interface ProfileErasureClient {
  /**
   * Call it when a person confirmed the deletion. The request passes the hold after network failures.
   * Rejects with a `NetworkError` with `aborted` when the signal aborts before the request is sent.
   * An abort after that leaves the outcome unknown and rejects with `AmbiguousProfileErasureError`.
   */
  erase(signal?: AbortSignal): Promise<ProfileErasureReceipt>;
  /** An abort of `options.signal` rejects with a `NetworkError` with `aborted`. */
  poll(
    operationId: string,
    options?: ProfileErasurePollingOptions,
  ): Promise<ProfileErasureOperation>;
}

/** A committed receipt whose durable key could not be removed from this device. */
export class ProfileErasureKeyCleanupError extends Error {
  public override readonly name = 'ProfileErasureKeyCleanupError';

  public constructor(
    public readonly receipt: ProfileErasureReceipt,
    cause: unknown,
  ) {
    super('The committed erasure key could not be removed.', { cause });
  }
}

/** Compatible with the ambiguous error contract in @baukit/data-contracts. */
export class AmbiguousProfileErasureError extends Error {
  public override readonly name = 'AmbiguousProfileErasureError';
  public readonly code = 'product_profile_erasure_ambiguous' as const;

  public constructor(cause: unknown) {
    super('The server erasure outcome is unknown.', { cause });
  }
}

/** Product rows are erased, but the retained identity deletion job needs operator repair. */
export class ProfileErasureOperationFailedError extends Error {
  public override readonly name = 'ProfileErasureOperationFailedError';
  public readonly code = 'erasure_operation_failed' as const;

  public constructor(public readonly operationId: string) {
    super('Identity deletion failed. Contact support with the erasure operation ID.');
  }
}

const UUID_PATTERN = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/iu;
const TIMESTAMP_PATTERN = /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?(?:Z|[+-]\d{2}:\d{2})$/u;
const IDEMPOTENCY_KEY_PATTERN = /^[\x21-\x7e]{16,128}$/u;
const INITIAL_DELAY_MS = 500;
const MAX_DELAY_MS = 5_000;
const MAX_ATTEMPTS = 8;

const OPERATION_ID_PLACEHOLDER = '{operationId}';

/** Creates a client for the erasure route and its fenced-subject status endpoint. */
export function createProfileErasureClient(
  options: ProfileErasureClientOptions,
): ProfileErasureClient {
  if (options.account.trim() === '') throw new TypeError('An erasure account is required.');
  const routes = options.routes ?? templateProfileErasureRoutes;
  if (!routes.statusPath.includes(OPERATION_ID_PLACEHOLDER)) {
    throw new TypeError('The erasure status path needs an {operationId} placeholder.');
  }
  const keys = createIdempotencyKeyStore({
    // An uncertain erasure must keep its key, even if the user returns much later.
    ttlMs: Number.MAX_SAFE_INTEGER,
    storage: options.storage,
    ...(options.keyFactory === undefined ? {} : { keyFactory: options.keyFactory }),
  });
  const intent = { account: options.account, operation: 'profile.erase', body: null };

  return {
    async erase(signal) {
      throwIfAborted(signal);
      const key = await keys.keyFor(intent);
      if (!IDEMPOTENCY_KEY_PATTERN.test(key))
        throw new TypeError('Invalid erasure idempotency key.');
      throwIfAborted(signal);
      let receipt: ProfileErasureReceipt;
      try {
        const response = await options.fetch(routes.erasePath, {
          method: routes.eraseMethod,
          passNetworkHold: true,
          headers: { 'Idempotency-Key': key },
          ...(signal === undefined ? {} : { signal }),
        });
        if (!response.ok) throw await normalizeResponseError(response);
        const value: unknown = await response.json();
        receipt = parseReceipt(value, response.status);
      } catch (cause) {
        if (cause instanceof ProfileErasureOperationFailedError) throw cause;
        if (cause instanceof UnsentError && cause.aborted) throw cause;
        if (isErasedFence(cause)) {
          receipt = { status: 'pending', operationId: null };
        } else if (isKeyConflict(cause) || classifyMutationError(cause) === 'key-refused') {
          await keys.settle(intent, key, 'key-refused');
          throw cause;
        } else if (classifyMutationError(cause) === 'not-committed') {
          throw cause;
        } else throw new AmbiguousProfileErasureError(cause);
      }
      try {
        await keys.settle(intent, key, 'committed');
      } catch (cause) {
        throw new ProfileErasureKeyCleanupError(receipt, cause);
      }
      return receipt;
    },
    async poll(operationId, polling = {}) {
      if (!UUID_PATTERN.test(operationId)) throw new TypeError('Invalid erasure operation ID.');
      const maxAttempts = positiveInteger(polling.maxAttempts ?? MAX_ATTEMPTS, 'maxAttempts');
      let delayMs = positiveInteger(polling.initialDelayMs ?? INITIAL_DELAY_MS, 'initialDelayMs');
      const maxDelayMs = positiveInteger(polling.maxDelayMs ?? MAX_DELAY_MS, 'maxDelayMs');
      delayMs = Math.min(delayMs, maxDelayMs);
      for (let attempt = 0; attempt < maxAttempts; attempt += 1) {
        throwIfAborted(polling.signal);
        const operation = await readOperation(
          options.fetch,
          routes.statusPath.replaceAll(OPERATION_ID_PLACEHOLDER, encodeURIComponent(operationId)),
          operationId,
          { ...polling, passNetworkHold: polling.passNetworkHold === true && attempt === 0 },
        );
        if (operation.status !== 'pending' || attempt === maxAttempts - 1) return operation;
        await retryDelay(delayMs, abortableSleep, polling.signal);
        delayMs = Math.min(delayMs * 2, maxDelayMs);
      }
      throw new RangeError('Invalid erasure polling limit.');
    },
  };
}

function isErasedFence(cause: unknown): boolean {
  return cause instanceof ApiError && cause.status === 401 && cause.code === 'profile_erased';
}

function isKeyConflict(cause: unknown): boolean {
  return cause instanceof ApiError && cause.code === 'erasure_idempotency_conflict';
}

async function readOperation(
  fetch: FetchImplementation,
  path: string,
  operationId: string,
  { signal, passNetworkHold = false }: ProfileErasurePollingOptions,
): Promise<ProfileErasureOperation> {
  try {
    const response = await fetch(path, {
      method: 'GET',
      passNetworkHold,
      ...(signal === undefined ? {} : { signal }),
    });
    throwIfAborted(signal);
    if (!response.ok) throw await normalizeResponseError(response);
    const value: unknown = await response.json();
    const operation = parseOperation(value);
    if (operation.operationId !== operationId)
      throw new TypeError('Erasure operation ID mismatch.');
    return operation;
  } catch (cause) {
    if (isErasedFence(cause)) return { status: 'pending', operationId };
    if (!(cause instanceof NetworkError)) throwIfAborted(signal);
    throw cause;
  }
}

function parseReceipt(value: unknown, status: number): ProfileErasureReceipt {
  const operation = parseOperation(value);
  if (status === 202 && operation.status === 'pending') {
    return { status: 'pending', operationId: operation.operationId };
  }
  if (status === 200 && operation.status === 'completed' && operation.completedAt !== undefined) {
    return { ...operation, completedAt: operation.completedAt };
  }
  if (status === 200 && operation.status === 'failed') {
    throw new ProfileErasureOperationFailedError(operation.operationId);
  }
  throw new TypeError('Invalid erasure receipt.');
}

function parseOperation(value: unknown): ProfileErasureOperation {
  if (typeof value !== 'object' || value === null)
    throw new TypeError('Invalid erasure operation.');
  const operationId: unknown = Reflect.get(value, 'operationId');
  const status: unknown = Reflect.get(value, 'status');
  const completedAt: unknown = Reflect.get(value, 'completedAt');
  if (typeof operationId !== 'string' || !UUID_PATTERN.test(operationId)) {
    throw new TypeError('Invalid erasure operation ID.');
  }
  if (status === 'pending' || status === 'failed') return { operationId, status };
  if (status !== 'completed') throw new TypeError('Invalid erasure operation status.');
  if (completedAt === undefined) return { operationId, status };
  if (
    typeof completedAt !== 'string' ||
    !TIMESTAMP_PATTERN.test(completedAt) ||
    !Number.isFinite(Date.parse(completedAt))
  ) {
    throw new TypeError('Invalid erasure completion time.');
  }
  return { operationId, status, completedAt };
}

function positiveInteger(value: number, name: string): number {
  if (!Number.isSafeInteger(value) || value <= 0) throw new RangeError(`${name} must be positive.`);
  return value;
}
