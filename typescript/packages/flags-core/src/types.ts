import { isOneOf } from '@baukit/type-guards';

/** A value a flag can resolve to: the OpenFeature boolean, string, number and object types. */
export type FlagValue = boolean | string | number | Readonly<Record<string, unknown>>;

/** Why a flag resolved to its value, as OpenFeature names it. */
export type FlagReason =
  'STATIC' | 'DEFAULT' | 'TARGETING_MATCH' | 'SPLIT' | 'CACHED' | 'DISABLED' | 'UNKNOWN' | 'ERROR';

/** Why evaluation failed, as OpenFeature names it. */
export type FlagErrorCode =
  | 'PROVIDER_NOT_READY'
  | 'FLAG_NOT_FOUND'
  | 'PARSE_ERROR'
  | 'TYPE_MISMATCH'
  | 'TARGETING_KEY_MISSING'
  | 'INVALID_CONTEXT'
  | 'GENERAL';

/** The outcome of one evaluation. On failure `value` is the caller's default and `reason` is `ERROR`. */
export interface FlagEvaluation<T extends FlagValue> {
  readonly key: string;
  readonly value: T;
  readonly variant?: string;
  readonly reason: FlagReason;
  readonly errorCode?: FlagErrorCode;
}

/** The subject and attributes a flag is evaluated for. */
export interface EvaluationContext {
  readonly targetingKey?: string;
  readonly [attribute: string]: unknown;
}

export const isFlagReason = isOneOf<FlagReason>([
  'STATIC',
  'DEFAULT',
  'TARGETING_MATCH',
  'SPLIT',
  'CACHED',
  'DISABLED',
  'UNKNOWN',
  'ERROR',
]);

export const isFlagErrorCode = isOneOf<FlagErrorCode>([
  'PROVIDER_NOT_READY',
  'FLAG_NOT_FOUND',
  'PARSE_ERROR',
  'TYPE_MISMATCH',
  'TARGETING_KEY_MISSING',
  'INVALID_CONTEXT',
  'GENERAL',
]);

/** Whether `value` has the same flag type as `fallback`. */
export function matchesType<T extends FlagValue>(value: unknown, fallback: T): value is T {
  if (typeof fallback === 'object') {
    return typeof value === 'object' && value !== null && !Array.isArray(value);
  }
  return typeof value === typeof fallback;
}

export function failed<T extends FlagValue>(
  key: string,
  fallback: T,
  errorCode: FlagErrorCode,
): FlagEvaluation<T> {
  return { key, value: fallback, reason: 'ERROR', errorCode };
}
