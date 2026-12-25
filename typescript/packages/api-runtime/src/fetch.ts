import { ignoreFailure } from '@baukit/async';
import {
  accountChangedError,
  bearer,
  isAccountChangedError,
  RequestAccount,
  type RefusedRequest,
  type RefusedSession,
} from './account.js';
import { OriginCooldown } from './cooldown.js';
import {
  ApiError,
  ApiUnavailableError,
  HttpError,
  isApiError,
  NetworkError,
  normalizeResponseError,
} from './errors.js';
import { REQUEST_ID_HEADER, UNAVAILABLE_SCOPE_HEADER } from './headers.js';
import type { ApiRuntimeOptions, FetchImplementation, UnauthorizedContext } from './index.js';
import { cloneRequest, createRequest, createUuid, isApiRequest } from './request.js';
import {
  isAbortError,
  nextRetryDelayMs,
  normalizeRetryOptions,
  retryAfterDelayMs,
  retryDelay,
  shouldRetryMethod,
  shouldRetryResponse,
  throwIfAborted,
  type NormalizedRetryOptions,
} from './retry.js';
import { attemptSignal } from './timeout.js';
import { refusedAccount } from './token-account.js';
import {
  askForRecovery,
  notifyObserver,
  RenewalError,
  requestToken,
  unsentError,
  UnsentError,
} from './unauthorized.js';

const UNAUTHORIZED_STATUS = 401;
const SERVICE_UNAVAILABLE_STATUS = 503;
const DEFAULT_REQUEST_TIMEOUT_MS = 30_000;
const RETRY = Symbol('retry');
type AttemptOutcome = Response | typeof RETRY;

export interface FetchSettings {
  readonly baseUrl: string;
  readonly requestConstructor: typeof Request;
  readonly transport: FetchImplementation;
  readonly requestIdFactory: () => string;
  readonly retry: NormalizedRetryOptions;
  readonly requestTimeoutMs: number | null;
  readonly cooldown: OriginCooldown | null;
  readonly now: () => number;
  readonly options: ApiRuntimeOptions;
}

interface FetchContext extends FetchSettings {
  readonly requestId: string;
  readonly account: RequestAccount;
}

interface AttemptState {
  request: Request;
  replaySource: Request | undefined;
  useOriginalRequest: boolean;
  retries: number;
  unauthorizedReplayUsed: boolean;
  timedOut: boolean;
}

export function fetchSettings(options: ApiRuntimeOptions, baseUrl: string): FetchSettings {
  const now = options.now ?? Date.now;
  return {
    baseUrl,
    requestConstructor: options.requestConstructor ?? globalThis.Request,
    transport: options.fetch ?? globalThis.fetch.bind(globalThis),
    requestIdFactory: options.requestIdFactory ?? createUuid,
    retry: normalizeRetryOptions(options.retry),
    requestTimeoutMs: normalizeRequestTimeout(options.requestTimeoutMs),
    cooldown: resolveCooldown(options.cooldown, now),
    now,
    options,
  };
}

function resolveCooldown(
  cooldown: ApiRuntimeOptions['cooldown'],
  now: () => number,
): OriginCooldown | null {
  if (cooldown === false) return null;
  if (cooldown instanceof OriginCooldown) return cooldown;
  return new OriginCooldown(cooldown ?? {}, now);
}

export async function runFetch(
  settings: FetchSettings,
  input: RequestInfo | URL,
  init: RequestInit | undefined,
): Promise<Response> {
  const context: FetchContext = {
    ...settings,
    requestId: settings.requestIdFactory(),
    account: new RequestAccount(settings.options.sessionSubject),
  };
  const request = await prepareRequest(context, input, init);
  const state: AttemptState = {
    request,
    replaySource: cloneRequest(request),
    useOriginalRequest: true,
    retries: 0,
    unauthorizedReplayUsed: false,
    timedOut: false,
  };
  for (;;) {
    throwIfAborted(state.request.signal, context.requestId);
    throwIfCoolingDown(context, state);
    const outcome = await runAttempt(context, state);
    if (outcome !== RETRY) {
      return outcome;
    }
  }
}

async function prepareRequest(
  context: FetchContext,
  input: RequestInfo | URL,
  init: RequestInit | undefined,
): Promise<Request> {
  try {
    const request = createRequest(input, init, context.baseUrl, context.requestConstructor);
    return await decorateRequest(context, request);
  } catch (cause) {
    if (cause instanceof UnsentError || isAccountChangedError(cause)) {
      throw cause;
    }
    throw unsentError(cause, context.requestId, init?.signal ?? null);
  }
}

async function runAttempt(context: FetchContext, state: AttemptState): Promise<AttemptOutcome> {
  try {
    const response = await sendAttempt(context, state);
    return await handleResponse(context, state, response);
  } catch (cause) {
    return handleFailure(context, state, cause);
  }
}

function normalizeRequestTimeout(timeoutMs: number | false | undefined): number | null {
  if (timeoutMs === false) {
    return null;
  }
  const value = timeoutMs ?? DEFAULT_REQUEST_TIMEOUT_MS;
  if (!Number.isFinite(value) || value <= 0) {
    throw new Error('requestTimeoutMs must be a finite positive number');
  }
  return value;
}

function originOf(state: AttemptState): string {
  return new URL(state.request.url).origin;
}

function routeOf(state: AttemptState): string {
  return `${state.request.method} ${new URL(state.request.url).pathname}`;
}

function isServiceWide(response: Response): boolean {
  return (
    response.status === SERVICE_UNAVAILABLE_STATUS && response.headers.has(UNAVAILABLE_SCOPE_HEADER)
  );
}

/** Rejects when the origin or the route is held, or only when the hold lasts past `until`. */
function throwIfCoolingDown(context: FetchContext, state: AttemptState, until = 0): void {
  const origin = originOf(state);
  const retryAt = context.cooldown?.blockedUntil(origin, routeOf(state)) ?? null;
  if (retryAt === null || retryAt <= until) return;
  const scope = context.cooldown?.blockedUntil(origin) === retryAt ? 'origin' : 'route';
  throw new ApiUnavailableError(context.requestId, retryAt, scope);
}

async function sendAttempt(context: FetchContext, state: AttemptState): Promise<Response> {
  const attempt = state.useOriginalRequest ? state.request : state.replaySource?.clone();
  if (attempt === undefined) {
    throw new TypeError('API request body cannot be replayed');
  }
  if (isApiRequest(attempt.url, context.baseUrl)) context.account.requireSame();
  state.useOriginalRequest = false;
  state.timedOut = false;
  const scope = attemptSignal(state.request.signal, context.requestTimeoutMs);
  try {
    const response = await context.transport(attempt, { signal: scope.signal });
    throwIfAborted(state.request.signal, context.requestId);
    context.cooldown?.recordResponse(originOf(state));
    return response;
  } catch (cause) {
    state.timedOut = scope.timedOut();
    throw cause;
  } finally {
    scope.dispose();
  }
}

async function handleResponse(
  context: FetchContext,
  state: AttemptState,
  response: Response,
): Promise<AttemptOutcome> {
  const retryAfterMs = retryAfterDelayMs(response, context.now());
  if (retryAfterMs !== null) {
    const route = isServiceWide(response) ? undefined : routeOf(state);
    context.cooldown?.coolDown(originOf(state), retryAfterMs, route);
  }
  if (
    state.replaySource !== undefined &&
    shouldRetryResponse(
      state.request,
      { status: response.status, retryAfterMs },
      state.retries,
      context.retry,
    )
  ) {
    if (response.body) void ignoreFailure(response.body.cancel(), 'the body is not read');
    await backOff(context, state, retryAfterMs);
    return RETRY;
  }
  if (response.ok) {
    return response;
  }
  const error = await normalizeResponseError(response);
  if (
    response.status !== UNAUTHORIZED_STATUS ||
    !isApiRequest(state.request.url, context.baseUrl)
  ) {
    throw error;
  }
  return handleUnauthorized(context, state, { response, error });
}

interface UnauthorizedResponse {
  readonly response: Response;
  readonly error: ApiError | HttpError;
}

async function handleUnauthorized(
  context: FetchContext,
  state: AttemptState,
  failure: UnauthorizedResponse,
): Promise<AttemptOutcome> {
  const { options, requestId, account } = context;
  const { error } = failure;
  if (isApiError(error, 'profile_erased')) {
    return failErased(context, state, failure);
  }
  if (state.unauthorizedReplayUsed) {
    return failExhausted(context, state, failure);
  }
  account.requireSame(error);
  const { match, renewedToken } = await refusedSession(context, state);
  account.requireSame(error);
  if (match === 'other') throw accountChangedError(error);
  if (match === 'unknown' && !account.isUnchanged()) throw error;
  if (options.onUnauthorized === undefined) {
    throw error;
  }
  if (renewedToken !== undefined && state.replaySource !== undefined) {
    await replayWithFreshCredentials(
      withToken(context, renewedToken),
      state,
      state.replaySource,
      failure,
    );
    return RETRY;
  }
  const recovery = await askForRecovery(
    options.onUnauthorized,
    unauthorizedContext(context, state, failure, state.replaySource !== undefined),
    requestId,
    () => account.hasEnded(state.request.headers.get('authorization'), options.tokenProvider),
  );
  throwIfAborted(state.request.signal, requestId);
  account.requireSame(error);
  if (recovery instanceof RenewalError) throw recovery;
  if (recovery !== 'retry-once' || state.replaySource === undefined) {
    throw error;
  }
  await replayWithFreshCredentials(context, state, state.replaySource, failure);
  return RETRY;
}

function withToken(context: FetchContext, token: string): FetchContext {
  const tokenProvider = () => Promise.resolve(token);
  return { ...context, options: { ...context.options, tokenProvider } };
}

/**
 * Reports an erased profile. A 401 that can be about another one than the current goes to its own hook,
 * also after an abort, because the app often cancels the requests of an account that signs out.
 */
async function failErased(
  context: FetchContext,
  state: AttemptState,
  failure: UnauthorizedResponse,
): Promise<never> {
  const { account, options } = context;
  const isCurrent = await account.isRefusalOfCurrentProfile(
    state.request.headers.get('authorization'),
    options.tokenProvider,
  );
  if (isCurrent) {
    throwIfAborted(state.request.signal, context.requestId);
    await runAccountHook(context, state, failure, options.onProfileErased);
  } else if (account.subject !== undefined || refusedAccount(state.request) !== undefined) {
    await runAccountHook(context, state, failure, options.onOtherProfileErased);
  }
  throwIfAborted(state.request.signal, context.requestId);
  throw failure.error;
}

/** Reports that no credentials are left, unless another account can be signed in. */
async function failExhausted(
  context: FetchContext,
  state: AttemptState,
  failure: UnauthorizedResponse,
): Promise<never> {
  const { match } = await refusedSession(context, state);
  context.account.requireSame(failure.error);
  if (match === 'other') throw accountChangedError(failure.error);
  if (match === 'same') {
    await runAccountHook(context, state, failure, context.options.onUnauthorizedExhausted);
  }
  throw failure.error;
}

async function runAccountHook(
  context: FetchContext,
  state: AttemptState,
  failure: UnauthorizedResponse,
  hook: ApiRuntimeOptions['onProfileErased'],
): Promise<void> {
  await notifyObserver(() => hook?.(unauthorizedContext(context, state, failure, false)));
  throwIfAborted(state.request.signal, context.requestId);
}

async function refusedSession(context: FetchContext, state: AttemptState): Promise<RefusedSession> {
  const session = await context.account.refusedSession(
    state.request.headers.get('authorization'),
    context.options.tokenProvider,
  );
  throwIfAborted(state.request.signal, context.requestId);
  return session;
}

function unauthorizedContext(
  context: FetchContext,
  state: AttemptState,
  failure: UnauthorizedResponse,
  canRetry: boolean,
): UnauthorizedContext {
  const { subject } = context.account;
  const refused = refusedAccount(state.request);
  return {
    ...failure,
    request: state.replaySource?.clone() ?? state.request,
    canRetry,
    ...(subject === undefined ? {} : { subject }),
    ...(refused === undefined ? {} : { refusedAccount: refused }),
  };
}

async function replayWithFreshCredentials(
  context: FetchContext,
  state: AttemptState,
  replaySource: Request,
  failure: UnauthorizedResponse,
): Promise<void> {
  const { error } = failure;
  const authorization = state.request.headers.get('authorization');
  state.unauthorizedReplayUsed = true;
  try {
    state.request = await decorateRequest(context, replaySource.clone(), { authorization, error });
  } catch (cause) {
    throwIfAborted(state.request.signal, context.requestId);
    if (cause === error) return failExhausted(context, state, failure);
    if (isAccountChangedError(cause)) throw cause;
    if (!(cause instanceof RenewalError)) {
      throw unsentError(cause, context.requestId, state.request.signal);
    }
    const hasEnded = await context.account.hasEnded(authorization, context.options.tokenProvider);
    throwIfAborted(state.request.signal, context.requestId);
    context.account.requireSame(error);
    throw hasEnded ? error : cause;
  }
  state.replaySource = cloneRequest(state.request);
  if (state.replaySource === undefined) {
    throw error;
  }
  state.useOriginalRequest = true;
  state.retries = 0;
}

async function handleFailure(
  context: FetchContext,
  state: AttemptState,
  cause: unknown,
): Promise<AttemptOutcome> {
  if (
    cause instanceof ApiError ||
    cause instanceof HttpError ||
    cause instanceof ApiUnavailableError ||
    cause instanceof UnsentError ||
    isAccountChangedError(cause)
  ) {
    throw cause;
  }
  const aborted = state.request.signal.aborted || (!state.timedOut && isAbortError(cause));
  if (!aborted) {
    context.cooldown?.recordNetworkFailure(originOf(state));
  }
  if (
    !aborted &&
    state.replaySource !== undefined &&
    shouldRetryMethod(state.request, context.retry) &&
    state.retries < context.retry.maxRetries
  ) {
    await backOff(context, state, null);
    return RETRY;
  }
  throw new NetworkError(
    failureMessage(aborted, state.timedOut),
    context.requestId,
    cause,
    aborted,
  );
}

function failureMessage(aborted: boolean, timedOut: boolean): string {
  if (aborted) {
    return 'API request was aborted';
  }
  return timedOut ? 'API request timed out' : 'API network request failed';
}

async function backOff(
  context: FetchContext,
  state: AttemptState,
  retryAfterMs: number | null,
): Promise<void> {
  const delayMs = nextRetryDelayMs(state.retries, context.retry, retryAfterMs);
  throwIfCoolingDown(context, state, context.now() + delayMs);
  await retryDelay(delayMs, context.retry.sleep, state.request.signal, context.requestId);
  state.retries += 1;
}

async function decorateRequest(
  context: FetchContext,
  request: Request,
  refused?: RefusedRequest,
): Promise<Request> {
  const { options, requestId } = context;
  throwIfAborted(request.signal, requestId);
  const headers = new Headers(request.headers);
  headers.set(REQUEST_ID_HEADER, requestId);

  if (options.tokenProvider !== undefined && isApiRequest(request.url, context.baseUrl)) {
    const token = await requestToken(options.tokenProvider, request.signal, requestId);
    throwIfAborted(request.signal, requestId);
    if (refused !== undefined) context.account.requireSameForReplay(token, refused);
    headers.delete('authorization');
    if (token !== null) {
      headers.set('authorization', bearer(token));
    }
  } else if (refused?.authorization === null) {
    context.account.requireSameForReplay(null, refused);
  }

  if (options.traceparentProvider !== undefined) {
    const traceparent = await options.traceparentProvider(request, { requestId });
    throwIfAborted(request.signal, requestId);
    if (traceparent !== null) {
      headers.set('traceparent', traceparent);
    }
  }

  return new context.requestConstructor(request, { headers });
}
