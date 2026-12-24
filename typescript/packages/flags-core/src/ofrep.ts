import { isRecord, isString } from '@baukit/type-guards';
import {
  failed,
  isFlagErrorCode,
  isFlagReason,
  matchesType,
  type EvaluationContext,
  type FlagEvaluation,
  type FlagValue,
} from './types.js';

const EVALUATE_PATH = 'ofrep/v1/evaluate/flags';
const DEFAULT_TIMEOUT_MS = 500;

export interface OfrepProviderOptions {
  /** The origin that serves `/ofrep/v1/evaluate/flags`, such as the product's own API. */
  readonly baseUrl: string;
  /** The transport, usually `createApiFetch` from `@baukit/api-runtime`, so calls join the request trace. */
  readonly fetch: typeof fetch;
  /** Extra request headers, such as a CSRF token. */
  readonly headers?: Readonly<Record<string, string>>;
  /** Gives up after this many milliseconds. Defaults to 500. */
  readonly timeoutMs?: number;
}

/** Evaluates flags over OFREP. Its promises never reject: failures resolve to the default. */
export interface OfrepProvider {
  evaluate<T extends FlagValue>(
    key: string,
    fallback: T,
    context?: EvaluationContext,
  ): Promise<FlagEvaluation<T>>;
  /** Evaluates every flag the server knows, for refreshing a store. Failures resolve to `undefined`. */
  evaluateAll(
    context?: EvaluationContext,
  ): Promise<Readonly<Record<string, FlagValue>> | undefined>;
}

interface Answer {
  readonly ok: boolean;
  readonly body: unknown;
}

export function createOfrepProvider(options: OfrepProviderOptions): OfrepProvider {
  const fetcher = options.fetch;
  const base = options.baseUrl.endsWith('/') ? options.baseUrl : `${options.baseUrl}/`;
  const timeoutMs = options.timeoutMs ?? DEFAULT_TIMEOUT_MS;

  /** The time limit covers the body too. A timer, because React Native has no `AbortSignal.timeout`. */
  async function post(path: string, context: EvaluationContext): Promise<Answer | undefined> {
    const controller = new AbortController();
    const timer = setTimeout(() => {
      controller.abort();
    }, timeoutMs);
    try {
      const response = await fetcher(new URL(path, base), {
        method: 'POST',
        headers: { 'content-type': 'application/json', ...options.headers },
        body: JSON.stringify({ context }),
        signal: controller.signal,
        credentials: 'same-origin',
      });
      return { ok: response.ok, body: await readJson(response) };
    } catch {
      return undefined;
    } finally {
      clearTimeout(timer);
    }
  }

  return {
    async evaluate(key, fallback, context = {}) {
      const answer = await post(`${EVALUATE_PATH}/${encodeURIComponent(key)}`, context);
      if (answer === undefined) return failed(key, fallback, 'PROVIDER_NOT_READY');
      return parseEvaluation(key, fallback, answer.body, answer.ok);
    },
    async evaluateAll(context = {}) {
      const answer = await post(EVALUATE_PATH, context);
      return answer?.ok === true ? parseBulk(answer.body) : undefined;
    },
  };
}

async function readJson(response: Response): Promise<unknown> {
  try {
    const body: unknown = await response.json();
    return body;
  } catch {
    return undefined;
  }
}

/** Reads one OFREP evaluation body. Exported for adapters that fetch it another way. */
export function parseEvaluation<T extends FlagValue>(
  key: string,
  fallback: T,
  body: unknown,
  ok = true,
): FlagEvaluation<T> {
  if (!isRecord(body)) return failed(key, fallback, ok ? 'PARSE_ERROR' : 'GENERAL');
  const { value, reason, variant, errorCode } = body;
  if (errorCode !== undefined || !ok) {
    return failed(key, fallback, isFlagErrorCode(errorCode) ? errorCode : 'GENERAL');
  }
  if (!matchesType(value, fallback)) return failed(key, fallback, 'TYPE_MISMATCH');
  const known = isFlagReason(reason) ? reason : 'UNKNOWN';
  return isString(variant) ? { key, value, reason: known, variant } : { key, value, reason: known };
}

function isFlagValue(value: unknown): value is FlagValue {
  return (
    typeof value === 'boolean' ||
    typeof value === 'string' ||
    typeof value === 'number' ||
    isRecord(value)
  );
}

function parseBulk(body: unknown): Readonly<Record<string, FlagValue>> | undefined {
  if (!isRecord(body)) return undefined;
  const { flags } = body;
  if (!Array.isArray(flags)) return undefined;
  const values: Record<string, FlagValue> = {};
  for (const flag of flags) {
    if (!isRecord(flag)) continue;
    const { key, value } = flag;
    if (isString(key) && isFlagValue(value)) values[key] = value;
  }
  return values;
}
