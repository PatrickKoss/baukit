/** A plain JSON object: not `null` and not an array. */
export function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

export function isString(value: unknown): value is string {
  return typeof value === 'string';
}

export function isNonEmptyString(value: unknown): value is string {
  return typeof value === 'string' && value !== '';
}

export function isBoolean(value: unknown): value is boolean {
  return typeof value === 'boolean';
}

export function isSafeInteger(value: unknown): value is number {
  return typeof value === 'number' && Number.isSafeInteger(value);
}

export function isNonNegativeSafeInteger(value: unknown): value is number {
  return isSafeInteger(value) && value >= 0;
}

export function isStringArray(value: unknown): value is string[] {
  return Array.isArray(value) && value.every(isString);
}

/** Wraps `guard` so it also accepts `null`. */
export function nullable<T>(
  guard: (value: unknown) => value is T,
): (value: unknown) => value is T | null {
  return (value): value is T | null => value === null || guard(value);
}

/** Builds a guard that accepts exactly the listed values. */
export function isOneOf<const T extends string | number | boolean | null>(
  values: readonly T[],
): (value: unknown) => value is T {
  const allowed = new Set<unknown>(values);
  return (value): value is T => allowed.has(value);
}

/**
 * Parses JSON and returns the value when `guard` accepts it. Malformed JSON, a rejected value and
 * `null` text, as storage returns for a missing key, all give `undefined`.
 */
export function parseJson<T>(
  text: string | null,
  guard: (value: unknown) => value is T,
): T | undefined {
  if (text === null) return undefined;
  let value: unknown;
  try {
    value = JSON.parse(text);
  } catch {
    return undefined;
  }
  return guard(value) ? value : undefined;
}

/** The keys of a record you declared, with their types. Parsed data can hold other keys. */
export function keysOf<K extends string>(record: Readonly<Partial<Record<K, unknown>>>): K[] {
  return Object.keys(record) as K[];
}

/** An error that callers tell apart by `code`. The message is the code, so never show it to users. */
export class CodedError<Code extends string> extends Error {
  public override readonly name: string = 'CodedError';

  public constructor(
    public readonly code: Code,
    options?: ErrorOptions,
  ) {
    super(code, options);
  }
}

/** Whether `error` carries one of `codes`. Accepts any error object with a `code` field. */
export function hasErrorCode<const Code extends string>(
  error: unknown,
  ...codes: readonly Code[]
): error is { readonly code: Code } {
  return isRecord(error) && isOneOf(codes)(error['code']);
}
