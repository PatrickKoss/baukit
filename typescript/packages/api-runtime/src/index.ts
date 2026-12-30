/// <reference lib="dom" />

import createClient from 'openapi-fetch';
import type { Client, ClientOptions } from 'openapi-fetch';

import type { CooldownOptions, OriginCooldown } from './cooldown.js';
import type { ApiError, HttpError } from './errors.js';
import type { ExpectedAccount } from './expected-account.js';
import { fetchSettings, runFetch } from './fetch.js';
import type { TokenAccount } from './token-account.js';

export {
  unverifiedDisplayIdentityHintsFromJwt,
  type UnverifiedDisplayIdentityFallback,
  type UnverifiedDisplayIdentityHints,
} from './unverified-display-identity.js';
export {
  unverifiedSignInSessionFromJwt,
  type SignInOrganization,
  type SignInSession,
  type SignInUser,
} from './sign-in-session.js';

export { IDEMPOTENCY_KEY_HEADER, REQUEST_ID_HEADER, UNAVAILABLE_SCOPE_HEADER } from './headers.js';
export { OriginCooldown, type CooldownOptions } from './cooldown.js';
export {
  trackNetworkConnectivity,
  type DeviceNetwork,
  type DeviceNetworkState,
  type NetworkConnectivity,
} from '@baukit/async';
export {
  unverifiedTokenAccount,
  withoutTokenCredential,
  type ClearSessionOptions,
  type ErasedProfile,
  type TokenAccount,
} from './token-account.js';
export { isAccountChangedError, type AccountChangedError } from './account.js';
export type { ExpectedAccount } from './expected-account.js';
export { requestsSent } from './sent.js';
export {
  ApiError,
  ApiUnavailableError,
  HttpError,
  isApiError,
  isApiUnavailableError,
  isHttpError,
  isNetworkError,
  NetworkError,
  normalizeResponseError,
  parseApiErrorEnvelope,
  type ApiErrorEnvelope,
  type JsonValue,
  type UnavailableReason,
  type UnavailableScope,
} from './errors.js';
export { throwIfAborted } from './retry.js';

/** An explicitly selected API environment. */
export interface ApiEnvironmentConfig {
  readonly baseUrl: string;
  readonly environment: string;
}

/** A product-owned map from environment names to API base URLs. */
export type ApiEnvironmentMap = Readonly<Record<string, string>>;

/** Resolves an explicit environment name from a caller-provided map. */
export function resolveApiEnvironment(
  environment: string,
  environments: ApiEnvironmentMap,
): ApiEnvironmentConfig {
  const baseUrl = Object.hasOwn(environments, environment) ? environments[environment] : undefined;
  if (baseUrl === undefined) {
    throw new Error(`Unknown API environment: ${environment}`);
  }

  return { baseUrl: normalizeBaseUrl(baseUrl), environment };
}

/** Supplies an access token for each logical request. Token lifecycle and caching stay product-owned. */
export type TokenProvider = () => Promise<string | null>;

/** What the runtime knows about a request when it asks for a `traceparent`. */
export interface TraceparentContext {
  /** The `x-request-id` the runtime sends with this attempt. */
  readonly requestId: string;
}

/**
 * Supplies a W3C `traceparent` value. No tracing provider is installed by this package;
 * `@baukit/telemetry-web` and `@baukit/telemetry-native` provide one.
 */
export type TraceparentProvider = (
  request: Request,
  context: TraceparentContext,
) => string | null | Promise<string | null>;

/**
 * HTTP methods that may be opted into automatic retries.
 *
 * `POST` and `PATCH` retry only when the request carries an `Idempotency-Key` header.
 */
export type RetryableMethod = 'GET' | 'HEAD' | 'OPTIONS' | 'PUT' | 'DELETE' | 'POST' | 'PATCH';

/** Retry behavior for transient failures. */
export interface RetryOptions {
  /** Additional attempts after the initial attempt. Defaults to 2. */
  readonly maxRetries?: number;
  /** Initial backoff ceiling in milliseconds. Defaults to 100. */
  readonly baseDelayMs?: number;
  /** Maximum backoff ceiling in milliseconds. Defaults to 2,000. */
  readonly maxDelayMs?: number;
  /**
   * Longest `Retry-After` in milliseconds that one request waits for before it retries. With a longer
   * one it fails at once, and the cooldown holds the route for the whole time. Defaults to 30,000.
   */
  readonly maxRetryAfterMs?: number;
  /** Methods eligible for retries. Defaults to GET and HEAD. */
  readonly methods?: readonly RetryableMethod[];
  /** Random source used for full jitter. Defaults to `Math.random`. */
  readonly random?: () => number;
  /** Abort-aware delay seam, primarily useful for deterministic tests. */
  readonly sleep?: (delayMs: number, signal: AbortSignal | null) => Promise<void>;
}

/** The options of `fetch` and those the runtime adds. */
export interface ApiRequestInit extends RequestInit {
  /**
   * Sends the request although network failures hold the origin. Set it for a press on "Try again",
   * never for a call that a timer or a loop makes. A hold from `Retry-After` still rejects.
   */
  readonly passNetworkHold?: boolean;
  /**
   * Set it for work that was stored for one account. Before each send the session and the token must
   * belong to that account, otherwise the request fails with `account_changed`. A runtime without
   * `sessionSubject`, or a session that names nobody, fails too.
   */
  readonly expectedAccount?: ExpectedAccount;
}

/** The fetch shape accepted by browsers, React Native, and `openapi-fetch`. */
export type FetchImplementation = (
  input: RequestInfo | URL,
  init?: ApiRequestInit,
) => Promise<Response>;

/** Context delivered when a response has status 401. */
export interface UnauthorizedContext {
  readonly error: ApiError | HttpError;
  readonly request: Request;
  readonly response: Response;
  /** False when the request body cannot be cloned safely for replay. */
  readonly canRetry: boolean;
  /** `sessionSubject()` when the request was sent, if the option is configured. */
  readonly subject?: string;
  /** The account of the refused token. Unset for an opaque token or a request without one. */
  readonly refusedAccount?: TokenAccount;
}

/** Explicit outcome of a 401 hook. `handled` preserves the original normalized rejection. */
export type UnauthorizedRecovery = 'handled' | 'retry-once';

/**
 * Backward-compatible 401 notification or explicit recovery callback. A rejection means that the
 * credentials could not be renewed: the caller gets a `NetworkError` with that cause, not the 401.
 */
export type UnauthorizedHandler =
  | ((context: UnauthorizedContext) => void)
  | ((context: UnauthorizedContext) => Promise<void>)
  | ((context: UnauthorizedContext) => UnauthorizedRecovery)
  | ((context: UnauthorizedContext) => Promise<UnauthorizedRecovery>);

/** Notification emitted when an explicit credential replay also returns 401. */
export type UnauthorizedExhaustedHandler = (context: UnauthorizedContext) => void | Promise<void>;

/** Notification for a fenced product profile. Credential recovery is skipped. */
export type ProfileErasedHandler = (context: UnauthorizedContext) => void | Promise<void>;

interface CommonRuntimeOptions extends ApiEnvironmentConfig {
  readonly fetch?: FetchImplementation;
  readonly requestConstructor?: typeof Request;
  readonly tokenProvider?: TokenProvider;
  readonly traceparentProvider?: TraceparentProvider;
  readonly requestIdFactory?: () => string;
  readonly onUnauthorized?: UnauthorizedHandler;
  /**
   * Subject of the session that `tokenProvider` answers for, or `undefined` while it is unknown. The
   * runtime reads it when a request starts, before each send, when an answer arrives and after the caller
   * read its body. Once it names another account, the request fails with the code `account_changed` and is
   * not sent again. The server can have done a request that was already sent.
   * After a 401 the runtime also asks `tokenProvider` for the current token. When it names another
   * `sub` than the refused one, no hook runs and nothing is replayed. When it names the same one, the
   * 401 is recovered, also while this value is unset. When a token names none, both values must be set
   * and equal. Change the value in the same tick as the token. Without this option
   * a request can be repeated with the token of another account.
   */
  readonly sessionSubject?: () => string | undefined;
  readonly retry?: RetryOptions | false;
  /** Per-attempt timeout in milliseconds, combined with the caller's signal. Defaults to 30,000. */
  readonly requestTimeoutMs?: number | false;
  /**
   * Per-origin fail-fast cooldown. On by default and private to this runtime; pass one
   * `OriginCooldown` to several runtimes to share it, or `false` to disable it.
   */
  readonly cooldown?: CooldownOptions | OriginCooldown | false;
  /** Epoch-millisecond clock for cooldowns and `Retry-After` dates. Defaults to `Date.now`. */
  readonly now?: () => number;
}

/** Options of a runtime that keeps each request to the account it started for. */
export interface AccountBoundApiRuntimeOptions extends CommonRuntimeOptions {
  readonly sessionSubject: () => string | undefined;
  readonly onUnauthorizedExhausted?: UnauthorizedExhaustedHandler;
  readonly onProfileErased?: ProfileErasedHandler;
  /**
   * Runs instead of `onProfileErased` when the erased profile may not be the current one, for example
   * after another account signed in. Delete the local data that `subject` or `refusedAccount` names, and
   * keep the session. With a renewed token it can still be the current profile. Without a name no hook runs.
   */
  readonly onOtherProfileErased?: ProfileErasedHandler;
}

interface UnboundRuntimeOptions extends CommonRuntimeOptions {
  readonly onUnauthorizedExhausted?: never;
  readonly onProfileErased?: never;
  readonly onOtherProfileErased?: never;
}

/**
 * Options shared by the standalone fetch wrapper and generated clients. `onProfileErased`,
 * `onOtherProfileErased` and `onUnauthorizedExhausted` need `sessionSubject`. Without it a late 401 of
 * one account would run them for the account that signed in meanwhile, so creating the runtime throws.
 */
export type ApiRuntimeOptions = AccountBoundApiRuntimeOptions | UnboundRuntimeOptions;

/** A configured runtime that can be handed to a product's generated client. */
export interface ApiRuntime extends ApiEnvironmentConfig {
  readonly fetch: FetchImplementation;
}

/**
 * The fetch of a runtime with `sessionSubject`. It rejects with `account_changed` instead of sending a
 * request with the token of another account or returning an answer after another one signed in. A wrapper around it is not one until it says so itself.
 */
export interface AccountBoundFetch extends FetchImplementation {
  readonly accountBound: true;
}

/** A runtime with `sessionSubject`. */
export interface AccountBoundApiRuntime extends ApiRuntime {
  readonly fetch: AccountBoundFetch;
}

/** Creates the fetch runtime used by standalone callers and generated clients. */
export function createApiRuntime(options: AccountBoundApiRuntimeOptions): AccountBoundApiRuntime;
export function createApiRuntime(options: ApiRuntimeOptions): ApiRuntime;
export function createApiRuntime(options: ApiRuntimeOptions): ApiRuntime {
  const baseUrl = normalizeBaseUrl(options.baseUrl);
  return {
    baseUrl,
    environment: options.environment,
    fetch: createApiFetch({ ...options, baseUrl }),
  };
}

/** Creates an `openapi-fetch` client backed by the Baukit runtime. */
export function createApiClient<Paths extends object>(
  runtimeOptions: ApiRuntimeOptions,
  clientOptions: Omit<ClientOptions, 'baseUrl' | 'fetch'> = {},
): Client<Paths> {
  const runtime = createApiRuntime(runtimeOptions);
  return createClient<Paths>({ ...clientOptions, baseUrl: runtime.baseUrl, fetch: runtime.fetch });
}

/** Creates a standalone fetch wrapper with auth, request IDs, errors, and safe retries. */
export function createApiFetch(options: AccountBoundApiRuntimeOptions): AccountBoundFetch;
export function createApiFetch(options: ApiRuntimeOptions): FetchImplementation;
export function createApiFetch(options: ApiRuntimeOptions): FetchImplementation {
  requireSubjectForAccountHooks(options);
  const settings = fetchSettings(options, normalizeBaseUrl(options.baseUrl));
  const fetch: FetchImplementation = (input, init) => runFetch(settings, input, init);
  return options.sessionSubject === undefined
    ? fetch
    : Object.assign(fetch, { accountBound: true as const });
}

function requireSubjectForAccountHooks(options: ApiRuntimeOptions): void {
  if (options.sessionSubject !== undefined) return;
  for (const hook of [
    'onProfileErased',
    'onOtherProfileErased',
    'onUnauthorizedExhausted',
  ] as const) {
    if (options[hook] !== undefined) throw new Error(`${hook} requires sessionSubject`);
  }
}

/** Expected request fields used by MockFetch assertions. */
export interface MockRequestExpectation {
  readonly method?: string;
  readonly url?: string;
  readonly headers?: Readonly<Record<string, string>>;
}

/** A queued response factory for MockFetch. */
export type MockFetchHandler = (request: Request) => Response | Promise<Response>;

/** A small queued fetch transport for product and package tests. */
export class MockFetch {
  readonly requests: Request[] = [];
  readonly fetch: FetchImplementation;
  readonly #queue: (Response | Error | MockFetchHandler)[] = [];

  constructor() {
    this.fetch = async (input, init) => {
      const request = new Request(input, init);
      this.requests.push(request.clone());
      const next = this.#queue.shift();
      if (next === undefined) {
        throw new Error('MockFetch has no queued response');
      }
      if (next instanceof Error) {
        throw next;
      }
      return typeof next === 'function' ? next(request) : next;
    };
  }

  /** Adds a response, transport error, or response factory to the queue. */
  enqueue(next: Response | Error | MockFetchHandler): this {
    this.#queue.push(next);
    return this;
  }

  /** Adds a JSON response to the queue. */
  enqueueJson(body: unknown, init: ResponseInit = {}): this {
    const headers = new Headers(init.headers);
    if (!headers.has('content-type')) {
      headers.set('content-type', 'application/json');
    }
    return this.enqueue(new Response(JSON.stringify(body), { ...init, headers }));
  }

  /** Returns one recorded request or throws a clear assertion error. */
  request(index: number): Request {
    const request = this.requests[index];
    if (request === undefined) {
      throw new Error(`MockFetch request ${String(index)} was not recorded`);
    }
    return request;
  }

  /** Asserts selected fields of a recorded request without a test-framework dependency. */
  assertRequest(index: number, expected: MockRequestExpectation): void {
    const request = this.request(index);
    if (expected.method !== undefined && request.method !== expected.method.toUpperCase()) {
      throw new Error(`Expected request method ${expected.method}, received ${request.method}`);
    }
    if (expected.url !== undefined && request.url !== expected.url) {
      throw new Error(`Expected request URL ${expected.url}, received ${request.url}`);
    }
    for (const [name, value] of Object.entries(expected.headers ?? {})) {
      const received = request.headers.get(name);
      if (received !== value) {
        throw new Error(`Expected request header ${name}=${value}, received ${String(received)}`);
      }
    }
  }

  /** Asserts that every queued result has been consumed. */
  assertQueueEmpty(): void {
    if (this.#queue.length !== 0) {
      throw new Error(`MockFetch has ${String(this.#queue.length)} queued result(s) remaining`);
    }
  }
}

function normalizeBaseUrl(baseUrl: string): string {
  let parsed: URL;
  try {
    parsed = new URL(baseUrl);
  } catch (cause) {
    throw new Error(`API base URL must be absolute: ${baseUrl}`, { cause });
  }
  if (parsed.protocol !== 'http:' && parsed.protocol !== 'https:') {
    throw new Error(`API base URL must use HTTP or HTTPS: ${baseUrl}`);
  }
  if (parsed.search !== '' || parsed.hash !== '') {
    throw new Error(`API base URL must not contain a query or fragment: ${baseUrl}`);
  }
  return parsed.toString().replace(/\/$/u, '');
}
