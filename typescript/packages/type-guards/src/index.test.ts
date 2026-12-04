import { describe, expect, expectTypeOf, it } from 'vitest';
import {
  CodedError,
  hasErrorCode,
  isBoolean,
  isNonEmptyString,
  isNonNegativeSafeInteger,
  isOneOf,
  isRecord,
  isSafeInteger,
  isString,
  isStringArray,
  keysOf,
  nullable,
  parseJson,
} from './index.js';

describe('type guards', () => {
  it('accepts only plain objects as records', () => {
    expect(isRecord({ a: 1 })).toBe(true);
    expect(isRecord(Object.create(null))).toBe(true);
    expect(isRecord([])).toBe(false);
    expect(isRecord(null)).toBe(false);
    expect(isRecord('x')).toBe(false);
  });

  it('separates strings from non-empty strings', () => {
    expect(isString('')).toBe(true);
    expect(isNonEmptyString('')).toBe(false);
    expect(isNonEmptyString('a')).toBe(true);
    expect(isString(1)).toBe(false);
  });

  it('accepts safe integers and rejects fractions, NaN and huge values', () => {
    expect(isSafeInteger(-3)).toBe(true);
    expect(isSafeInteger(1.5)).toBe(false);
    expect(isSafeInteger(Number.NaN)).toBe(false);
    expect(isSafeInteger(2 ** 53)).toBe(false);
    expect(isNonNegativeSafeInteger(0)).toBe(true);
    expect(isNonNegativeSafeInteger(-1)).toBe(false);
  });

  it('checks booleans and string arrays', () => {
    expect(isBoolean(false)).toBe(true);
    expect(isBoolean(0)).toBe(false);
    expect(isStringArray(['a', 'b'])).toBe(true);
    expect(isStringArray(['a', 1])).toBe(false);
    expect(isStringArray('a')).toBe(false);
  });

  it('extends a guard with null', () => {
    const nullableString = nullable(isString);
    expect(nullableString(null)).toBe(true);
    expect(nullableString('a')).toBe(true);
    expect(nullableString(undefined)).toBe(false);
  });
});

describe('isOneOf', () => {
  it('accepts only the listed values and narrows to them', () => {
    const isTheme = isOneOf(['light', 'dark']);
    const value: unknown = 'dark';
    expect(isTheme(value)).toBe(true);
    expect(isTheme('blue')).toBe(false);
    expect(isOneOf([15, 30])('15')).toBe(false);
    if (isTheme(value)) expectTypeOf(value).toEqualTypeOf<'light' | 'dark'>();
  });
});

describe('parseJson', () => {
  it('returns the value only when the guard accepts it', () => {
    expect(parseJson('["a"]', isStringArray)).toEqual(['a']);
    expect(parseJson('[1]', isStringArray)).toBeUndefined();
  });

  it('gives undefined for malformed JSON and for a missing storage value', () => {
    expect(parseJson('{', isRecord)).toBeUndefined();
    expect(parseJson(null, nullable(isRecord))).toBeUndefined();
  });
});

describe('keysOf', () => {
  it('keeps the key type of constants and interfaces with optional fields', () => {
    interface Filter {
      readonly owner: string;
      readonly tag?: string;
    }
    const filter: Filter = { owner: 'a' };
    expect(keysOf({ a: 1, b: 2 })).toEqual(['a', 'b']);
    expectTypeOf(keysOf({ a: 1, b: 2 })).toEqualTypeOf<('a' | 'b')[]>();
    expectTypeOf(keysOf(filter)).toEqualTypeOf<('owner' | 'tag')[]>();
  });
});

describe('CodedError and hasErrorCode', () => {
  it('carries the code and the cause', () => {
    const cause = new Error('socket closed');
    const error = new CodedError('sync_failed', { cause });
    expect(error).toMatchObject({ name: 'CodedError', code: 'sync_failed', cause });
    expect(error.message).toBe('sync_failed');
    expectTypeOf(error.code).toEqualTypeOf<'sync_failed'>();
  });

  it('matches any error with one of the codes', () => {
    const error: unknown = new CodedError('not_found');
    expect(hasErrorCode(error, 'not_found')).toBe(true);
    expect(hasErrorCode(error, 'offline', 'not_found')).toBe(true);
    expect(hasErrorCode(error, 'offline')).toBe(false);
    expect(hasErrorCode(Object.assign(new Error('x'), { code: 'offline' }), 'offline')).toBe(true);
    expect(hasErrorCode(new Error('not_found'), 'not_found')).toBe(false);
    expect(hasErrorCode(undefined, 'not_found')).toBe(false);
    if (hasErrorCode(error, 'offline', 'not_found')) {
      expectTypeOf(error.code).toEqualTypeOf<'offline' | 'not_found'>();
    }
  });
});
