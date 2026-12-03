import { TraceError } from './error.js';

export type TraceInteger = number | bigint;

export type TraceValue =
  string | TraceInteger | boolean | readonly TraceValue[] | { readonly [key: string]: TraceValue };

export type TraceMap = Readonly<Record<string, TraceValue>>;

export interface TraceRecord {
  readonly model: string;
  readonly node: string;
  readonly event: string;
  readonly args?: TraceMap;
  readonly state?: TraceMap;
  readonly vc?: Readonly<Record<string, TraceInteger>>;
}

const SCHEMA_VERSION = 1;
const I64_MAX = 9223372036854775807n;
const I64_MIN = -9223372036854775808n;
const NAME = /^[A-Za-z][A-Za-z0-9_]*$/;
const KEY = /^[!#-[\]-~]+$/;

export const isTraceName = (value: string): boolean => NAME.test(value);

/** Encodes one schema v1 line without the trailing newline. */
export function encodeLine(seq: TraceInteger, clock: TraceInteger, record: TraceRecord): string {
  const seqValue = counter('seq', seq);
  if (seqValue === 0n) throw new TraceError('out_of_range', 'seq 0 is out of range');
  const vc = record.vc === undefined ? '' : `,"vc":${encodeCounters(record.vc)}`;
  if (record.node === '') throw new TraceError('invalid_name', 'invalid node ""');
  return (
    `{"v":${String(SCHEMA_VERSION)},"model":${JSON.stringify(checkedName('model', record.model))}` +
    `,"seq":${seqValue.toString()},"clock":${counter('clock', clock).toString()}${vc}` +
    `,"node":${JSON.stringify(record.node)}` +
    `,"event":${JSON.stringify(checkedName('event', record.event))}` +
    `,"args":${encodeMap(record.args ?? {})},"state":${encodeMap(record.state ?? {})}}`
  );
}

function checkedName(field: string, value: string): string {
  if (!isTraceName(value)) {
    throw new TraceError('invalid_name', `invalid ${field} ${JSON.stringify(value)}`);
  }
  return value;
}

function integer(field: string, value: TraceInteger): bigint {
  if (typeof value === 'bigint') return value;
  if (!Number.isSafeInteger(value)) {
    throw new TraceError(
      'invalid_value',
      `${field} ${String(value)} is not a safe integer; pass a bigint`,
    );
  }
  return BigInt(value);
}

function counter(field: string, value: TraceInteger): bigint {
  const result = integer(field, value);
  if (result < 0n || result > I64_MAX) {
    throw new TraceError('out_of_range', `${field} ${result.toString()} is out of range`);
  }
  return result;
}

function checkedKey(key: string): string {
  if (!KEY.test(key)) {
    throw new TraceError(
      'invalid_key',
      `invalid key ${JSON.stringify(key)}: keys are printable ASCII without space, quote or backslash`,
    );
  }
  return key;
}

const sortedEntries = <T>(map: Readonly<Record<string, T>>): [string, T][] =>
  Object.entries(map)
    .map(([key, value]): [string, T] => [checkedKey(key), value])
    .sort(([left], [right]) => (left < right ? -1 : 1));

function encodeCounters(vc: Readonly<Record<string, TraceInteger>>): string {
  const fields = sortedEntries(vc).map(
    ([key, value]) => `${JSON.stringify(key)}:${counter('vc', value).toString()}`,
  );
  return `{${fields.join(',')}}`;
}

function encodeMap(map: TraceMap): string {
  const fields = sortedEntries(map).map(
    ([key, value]) => `${JSON.stringify(key)}:${encodeValue(value)}`,
  );
  return `{${fields.join(',')}}`;
}

function encodeValue(value: TraceValue): string {
  if (typeof value === 'string' || typeof value === 'boolean') return JSON.stringify(value);
  if (typeof value === 'number' || typeof value === 'bigint') {
    const result = integer('value', value);
    if (result < I64_MIN || result > I64_MAX) {
      throw new TraceError('out_of_range', `value ${result.toString()} is out of range`);
    }
    return result.toString();
  }
  if (isList(value)) return `[${value.map(encodeValue).join(',')}]`;
  return encodeMap(value);
}

const isList = (value: TraceValue): value is readonly TraceValue[] => Array.isArray(value);
