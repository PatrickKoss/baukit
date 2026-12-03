import { readFileSync } from 'node:fs';

import { isNonEmptyString, isRecord } from '@baukit/type-guards';
import { describe, expect, it } from 'vitest';

import { encodeLine, type TraceRecord, type TraceValue } from './encode.js';
import { TraceError } from './error.js';

const vectorsUrl = new URL('../../../../fixtures/trace/generated-v1.json', import.meta.url);

interface ReviverContext {
  readonly source?: string;
}

/** Integers outside the safe range keep their digits as a bigint. */
function parseWithBigInts(text: string): unknown {
  return JSON.parse(text, (_key: string, value: unknown, context?: ReviverContext) =>
    typeof value === 'number' &&
    !Number.isSafeInteger(value) &&
    context?.source !== undefined &&
    /^-?\d+$/.test(context.source)
      ? BigInt(context.source)
      : value,
  );
}

interface Vector {
  readonly name: string;
  readonly seq: TraceValue;
  readonly clock: TraceValue;
  readonly record: TraceRecord;
  readonly line?: string;
  readonly error?: string;
}

function isTraceValue(value: unknown): value is TraceValue {
  if (['string', 'number', 'bigint', 'boolean'].includes(typeof value)) return true;
  if (Array.isArray(value)) return value.every(isTraceValue);
  return isRecord(value) && Object.values(value).every(isTraceValue);
}

function isTraceMap(value: unknown): value is Record<string, TraceValue> {
  return isRecord(value) && isTraceValue(value);
}

function isCounterMap(value: unknown): value is Record<string, number | bigint> {
  return (
    isRecord(value) &&
    Object.values(value).every((item) => typeof item === 'number' || typeof item === 'bigint')
  );
}

function toRecord(input: Record<string, unknown>): TraceRecord {
  const { model, node, event, args, state, vc } = input;
  if (typeof model !== 'string' || typeof node !== 'string' || typeof event !== 'string') {
    throw new Error('trace vector lacks model, node or event');
  }
  if (!isTraceMap(args) || !isTraceMap(state)) throw new Error('trace vector lacks args or state');
  if (vc !== undefined && !isCounterMap(vc)) throw new Error('trace vector has a malformed vc');
  return { model, node, event, args, state, ...(vc === undefined ? {} : { vc }) };
}

function toVector(entry: unknown): Vector {
  if (!isRecord(entry) || !isNonEmptyString(entry['name']) || !isRecord(entry['input'])) {
    throw new Error('malformed trace vector');
  }
  const input = entry['input'];
  if (!isTraceValue(input['seq']) || !isTraceValue(input['clock'])) {
    throw new Error('trace vector lacks seq or clock');
  }
  return {
    name: entry['name'],
    seq: input['seq'],
    clock: input['clock'],
    record: toRecord(input),
    ...(isNonEmptyString(entry['line']) ? { line: entry['line'] } : {}),
    ...(isNonEmptyString(entry['error']) ? { error: entry['error'] } : {}),
  };
}

function loadVectors(): { valid: Vector[]; invalid: Vector[] } {
  const document = parseWithBigInts(readFileSync(vectorsUrl, 'utf8'));
  if (
    !isRecord(document) ||
    !Array.isArray(document['valid']) ||
    !Array.isArray(document['invalid'])
  ) {
    throw new Error('malformed trace vector file');
  }
  return { valid: document['valid'].map(toVector), invalid: document['invalid'].map(toVector) };
}

const vectors = loadVectors();
const counter = (value: TraceValue): number | bigint => {
  if (typeof value === 'number' || typeof value === 'bigint') return value;
  throw new Error(`counter ${JSON.stringify(value)} is not an integer`);
};

describe('trace event schema v1 vectors', () => {
  it('covers every vector class', () => {
    expect(vectors.valid.length).toBeGreaterThan(0);
    expect(new Set(vectors.invalid.map((vector) => vector.error))).toEqual(
      new Set(['invalid_key', 'invalid_name', 'out_of_range']),
    );
  });

  it.each(vectors.valid.map((vector) => [vector.name, vector] as const))(
    'encodes %s byte for byte',
    (_name, vector) => {
      expect(encodeLine(counter(vector.seq), counter(vector.clock), vector.record)).toBe(
        vector.line,
      );
    },
  );

  it.each(vectors.invalid.map((vector) => [vector.name, vector] as const))(
    'rejects %s',
    (_name, vector) => {
      const encode = (): string =>
        encodeLine(counter(vector.seq), counter(vector.clock), vector.record);
      expect(encode).toThrow(TraceError);
      try {
        encode();
      } catch (error) {
        expect(error instanceof TraceError ? error.kind : undefined).toBe(vector.error);
      }
    },
  );
});

describe('values a TypeScript type cannot exclude', () => {
  const record = (args: Record<string, TraceValue>): TraceRecord => ({
    model: 'JobLease',
    node: 'w1',
    event: 'Claim',
    args,
  });

  it('rejects a float', () => {
    expect(() => encodeLine(1, 1, record({ ratio: 0.5 }))).toThrow(
      expect.objectContaining({ kind: 'invalid_value' }),
    );
  });

  it('rejects an unsafe number and accepts the same value as a bigint', () => {
    expect(() => encodeLine(1, 1, record({ big: 2 ** 60 }))).toThrow(
      expect.objectContaining({ kind: 'invalid_value' }),
    );
    expect(encodeLine(1, 1, record({ big: 2n ** 60n }))).toContain('"big":1152921504606846976');
  });

  it('rejects a bigint outside i64', () => {
    expect(() => encodeLine(1, 1, record({ big: 2n ** 63n }))).toThrow(
      expect.objectContaining({ kind: 'out_of_range' }),
    );
  });

  it('rejects a negative clock', () => {
    expect(() => encodeLine(1, -1, record({}))).toThrow(
      expect.objectContaining({ kind: 'out_of_range' }),
    );
  });
});
