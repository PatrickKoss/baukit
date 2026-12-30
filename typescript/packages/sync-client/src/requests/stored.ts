import type { JsonValue, KeyValueStore } from '@baukit/data-contracts';
import {
  CodedError,
  isNonEmptyString,
  isNonNegativeSafeInteger,
  isRecord,
  isSafeInteger,
  isString,
} from '@baukit/type-guards';

import type { Refusal, RequestQueueErrorCode, UnknownCause } from './contracts.js';

const FORMAT = 1;
const INDEX_KEY = 'baukit.requests/index';
const ENTRY_PREFIX = 'baukit.requests/entry/';

export interface RequestPosition {
  readonly id: string;
  readonly lane: string;
}

/** The order of the list and what the queue knows about the clock. */
export interface StoredIndex {
  readonly latestSeenMs: number;
  readonly clockResets: number;
  readonly entries: readonly RequestPosition[];
}

/** When `send` last got the request. */
export interface LastAttempt {
  readonly lastAttemptAtMs: number;
  /** The times of the entry count only while the index has the same number. */
  readonly clockResets: number;
}

export type StoredState =
  | { readonly name: 'waiting' }
  | ({ readonly name: 'uncertain'; readonly firstAttemptAtMs: number } & LastAttempt)
  | { readonly name: 'refused'; readonly refusal: Refusal }
  /** After `not-applied` the cause decides whether the request is refused or gets a new key. */
  | ({ readonly name: 'unknown'; readonly cause: UnknownCause } & LastAttempt);

export interface StoredEntry {
  readonly kind: string;
  readonly version: number;
  readonly body: JsonValue;
  readonly addedAtMs: number;
  readonly key: string;
  readonly state: StoredState;
}

/** The list itself can't be read, so nobody knows what it holds. */
export class UnreadableIndexError extends CodedError<RequestQueueErrorCode> {
  constructor(
    readonly reason: 'damaged' | 'newer',
    cause?: unknown,
  ) {
    super('request_queue_unreadable', { cause });
  }
}

/** Rejects with an `UnreadableIndexError` when the list is damaged or newer. */
export async function readIndex(keyValues: KeyValueStore): Promise<StoredIndex> {
  let value: JsonValue | undefined;
  try {
    value = await keyValues.get(INDEX_KEY);
  } catch (cause) {
    throw cause instanceof TypeError ? new UnreadableIndexError('damaged', cause) : cause;
  }
  if (value === undefined) return { latestSeenMs: 0, clockResets: 0, entries: [] };
  if (
    !isRecord(value) ||
    value['format'] !== FORMAT ||
    !isSafeInteger(value['latestSeenMs']) ||
    !isNonNegativeSafeInteger(value['clockResets']) ||
    !isPositions(value['entries'])
  ) {
    throw new UnreadableIndexError(isNewer(value) ? 'newer' : 'damaged');
  }
  return {
    latestSeenMs: value['latestSeenMs'],
    clockResets: value['clockResets'],
    entries: value['entries'],
  };
}

export function writeIndex(keyValues: KeyValueStore, index: StoredIndex): Promise<void> {
  const entries = index.entries.map(({ id, lane }) => ({ id, lane }));
  return keyValues.set(INDEX_KEY, { ...index, format: FORMAT, entries });
}

/**
 * `undefined` for a missing, damaged or newer entry. Rejects when the storage fails. The stores throw a
 * TypeError for a payload that isn't JSON.
 */
export async function readEntry(
  keyValues: KeyValueStore,
  id: string,
): Promise<StoredEntry | undefined> {
  try {
    return parseEntry(await keyValues.get(ENTRY_PREFIX + id));
  } catch (cause) {
    if (cause instanceof TypeError) return undefined;
    throw cause;
  }
}

export function writeEntry(
  keyValues: KeyValueStore,
  id: string,
  entry: StoredEntry,
): Promise<void> {
  return keyValues.set(ENTRY_PREFIX + id, { ...entry, format: FORMAT, state: stateJson(entry) });
}

export function deleteEntry(keyValues: KeyValueStore, id: string): Promise<void> {
  return keyValues.delete(ENTRY_PREFIX + id);
}

/** Deletes the index and every entry, also those that no index names. */
export async function clearList(keyValues: KeyValueStore): Promise<void> {
  await keyValues.clearPrefix(ENTRY_PREFIX);
  await keyValues.delete(INDEX_KEY);
}

function isNewer(value: JsonValue): boolean {
  return isRecord(value) && isSafeInteger(value['format']) && value['format'] > FORMAT;
}

function isPositions(value: unknown): value is RequestPosition[] {
  return (
    Array.isArray(value) &&
    value.every((item) => isRecord(item) && isNonEmptyString(item['id']) && isString(item['lane']))
  );
}

function stateJson({ state }: StoredEntry): JsonValue {
  if (state.name === 'refused') return { ...state, refusal: { ...state.refusal } };
  if (state.name === 'unknown') return { ...state, cause: { ...state.cause } };
  return { ...state };
}

function parseEntry(value: JsonValue | undefined): StoredEntry | undefined {
  if (!isRecord(value) || value['format'] !== FORMAT) return undefined;
  const { kind, version, body, addedAtMs, key } = value;
  const state = parseState(value['state']);
  if (
    !isString(kind) ||
    !isSafeInteger(version) ||
    body === undefined ||
    !isSafeInteger(addedAtMs) ||
    !isNonEmptyString(key) ||
    state === undefined
  ) {
    return undefined;
  }
  return { kind, version, body, addedAtMs, key, state };
}

function parseState(value: unknown): StoredState | undefined {
  if (!isRecord(value)) return undefined;
  switch (value['name']) {
    case 'waiting':
      return { name: 'waiting' };
    case 'uncertain': {
      const { firstAttemptAtMs } = value;
      const attempt = parseAttempt(value);
      if (!isSafeInteger(firstAttemptAtMs) || attempt === undefined) return undefined;
      return { name: 'uncertain', firstAttemptAtMs, ...attempt };
    }
    case 'refused': {
      const refusal = parseRefusal(value['refusal']);
      return refusal && { name: 'refused', refusal };
    }
    case 'unknown': {
      const cause = parseCause(value['cause']);
      const attempt = parseAttempt(value);
      return cause && attempt && { name: 'unknown', cause, ...attempt };
    }
    default:
      return undefined;
  }
}

function parseAttempt(value: Readonly<Record<string, unknown>>): LastAttempt | undefined {
  const { lastAttemptAtMs, clockResets } = value;
  if (!isSafeInteger(lastAttemptAtMs) || !isSafeInteger(clockResets)) return undefined;
  return { lastAttemptAtMs, clockResets };
}

function parseCause(value: unknown): UnknownCause | undefined {
  if (!isRecord(value)) return undefined;
  if (value['reason'] === 'too-late') return { reason: 'too-late' };
  const refusal = value['reason'] === 'refused' ? parseRefusal(value) : undefined;
  return refusal && { reason: 'refused', ...refusal };
}

function parseRefusal(value: unknown): Refusal | undefined {
  if (!isRecord(value) || !isSafeInteger(value['status'])) return undefined;
  const { status, code } = value;
  return isString(code) ? { status, code } : { status };
}
