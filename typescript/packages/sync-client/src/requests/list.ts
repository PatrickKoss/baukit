import type { JsonValue, KeyValueStore } from '@baukit/data-contracts';

import type {
  QueuedRequest,
  RemoveOptions,
  RequestKind,
  RequestStorage,
  UnknownCause,
} from './contracts.js';
import {
  clearList,
  deleteEntry,
  readEntry,
  readIndex,
  UnreadableIndexError,
  writeEntry,
  writeIndex,
  type LastAttempt,
  type RequestPosition,
  type StoredEntry,
  type StoredIndex,
  type StoredState,
} from './stored.js';

/** A device corrects its clock by less than this all the time. */
const CLOCK_TOLERANCE_MS = 60_000;

export type AnyKind = RequestKind<unknown>;
export type AnyBodies = Readonly<Record<string, unknown>>;

export interface RequestListOptions {
  readonly storage: RequestStorage;
  readonly kinds: ReadonlyMap<string, AnyKind>;
  readonly repeatForMs: number;
  readonly now: () => number;
  readonly keyFactory: () => string;
}

/** A request that the app can read. */
export interface ReadableRequest extends RequestPosition {
  readonly entry: StoredEntry;
  readonly kind: AnyKind;
  readonly body: unknown;
}

interface StepFields {
  /** As it is stored now. */
  readonly request: ReadableRequest;
  readonly attempt: LastAttempt;
}

export interface SendStep extends StepFields {
  readonly action: 'send';
  /** An earlier attempt can have reached the server. */
  readonly isRepeat: boolean;
}

export interface AskStep extends StepFields {
  readonly action: 'ask';
  readonly cause: UnknownCause;
  /** Milliseconds since the last attempt. `undefined` after the clock was set back. */
  readonly ageMs: number | undefined;
}

export type Step = SendStep | AskStep;

type NextStep = Promise<Step | { readonly action: 'stop'; readonly error: Error } | undefined>;

/** What a run knows when it looks for the next step. */
export interface StepSearch {
  /** Lanes that send nothing more in this run. The search adds the lanes that a request holds. */
  readonly endedLanes: Set<string>;
  /** The lane that ended the last run. It goes last, or its first request could stop the others for ever. */
  readonly lastLane: string | undefined;
}

/** The stored list. Each method is one transaction and awaits nothing else in it. */
export class RequestList {
  constructor(private readonly options: RequestListOptions) {}

  add(position: RequestPosition, request: Omit<StoredEntry, 'addedAtMs' | 'state'>): Promise<void> {
    return this.change(async (keyValues, index) => {
      const addedAtMs = this.options.now();
      await writeEntry(keyValues, position.id, {
        ...request,
        addedAtMs,
        state: { name: 'waiting' },
      });
      await writeIndex(keyValues, { ...index, entries: [...index.entries, position] });
    });
  }

  requests(): Promise<QueuedRequest<AnyBodies>[]> {
    return this.options.storage.withTransaction(async ({ keyValues }) => {
      const requests: QueuedRequest<AnyBodies>[] = [];
      for (const position of (await readIndex(keyValues)).entries) {
        requests.push(shown(position, await this.read(keyValues, position)));
      }
      return requests;
    });
  }

  withdraw(id: string, options: RemoveOptions): Promise<boolean> {
    return this.removeIf(id, options, (state) => state === 'waiting');
  }

  discard(id: string, options: RemoveOptions): Promise<boolean> {
    return this.removeIf(id, options, (state) => state !== 'waiting' && state !== 'uncertain');
  }

  private removeIf(
    id: string,
    { lane = false }: RemoveOptions,
    mayGo: (state: StoredState['name'] | undefined) => boolean,
  ): Promise<boolean> {
    return this.change(async (keyValues, index) => {
      const at = index.entries.findIndex((entry) => entry.id === id);
      const position = index.entries[at];
      if (position === undefined) return false;
      if (!mayGo((await this.read(keyValues, position))?.entry.state.name)) return false;
      const behind = index.entries.slice(at + 1).filter((entry) => entry.lane === position.lane);
      await remove(keyValues, index, [id, ...(lane ? behind.map((entry) => entry.id) : [])]);
      return true;
    });
  }

  /**
   * Finds the next request to work on and marks it before it is sent. `reasonToStop` is asked only when
   * there is one, and then nothing is marked. Every search stores the time, so that an offline device
   * notices a changed clock too.
   */
  nextStep({ endedLanes, lastLane }: StepSearch, reasonToStop: () => Error | undefined): NextStep {
    return this.change(async (keyValues, index) => {
      if (index.entries.length === 0) return undefined;
      await writeIndex(keyValues, index);
      const later = index.entries.filter((entry) => entry.lane === lastLane);
      const others = index.entries.filter((entry) => entry.lane !== lastLane);
      for (const position of [...others, ...later]) {
        if (endedLanes.has(position.lane)) continue;
        const request = await this.read(keyValues, position);
        if (request === undefined || request.entry.state.name === 'refused') {
          endedLanes.add(position.lane);
          continue;
        }
        const error = reasonToStop();
        if (error !== undefined) return { action: 'stop', error };
        return this.claim(keyValues, index, request);
      }
      return undefined;
    });
  }

  /**
   * The next step on the way to one request: the head of its lane. There is none when the head holds the
   * lane, and none for the request itself unless it certainly never left.
   */
  nextStepTo({ id, lane }: RequestPosition, reasonToStop: () => Error | undefined): NextStep {
    return this.change(async (keyValues, index) => {
      if (!index.entries.some((entry) => entry.id === id)) return undefined;
      await writeIndex(keyValues, index);
      const head = index.entries.find((entry) => entry.lane === lane);
      const request = head && (await this.read(keyValues, head));
      const state = request?.entry.state.name;
      if (request === undefined || state === 'refused') return undefined;
      if (request.id === id && state !== 'waiting') return undefined;
      const error = reasonToStop();
      if (error !== undefined) return { action: 'stop', error };
      return this.claim(keyValues, index, request);
    });
  }

  /** Deletes everything if the index is damaged at this moment. Resolves to whether it did. */
  startOver(): Promise<boolean> {
    return this.options.storage.withTransaction(async ({ keyValues }) => {
      try {
        await readIndex(keyValues);
        return false;
      } catch (error) {
        if (!(error instanceof UnreadableIndexError)) throw error;
        if (error.reason === 'newer') return false;
        await clearList(keyValues);
        return true;
      }
    });
  }

  /** Stores the outcome of a step. Resolves to false when the request is no longer the one that was sent. */
  settle(
    { id, entry }: ReadableRequest,
    outcome: 'done' | { readonly state: StoredState; readonly key?: string },
  ): Promise<boolean> {
    return this.change(async (keyValues, index) => {
      if ((await readEntry(keyValues, id))?.key !== entry.key) return false;
      if (outcome === 'done') await remove(keyValues, index, [id]);
      else await writeEntry(keyValues, id, { ...entry, ...outcome });
      return true;
    });
  }

  private async claim(
    keyValues: KeyValueStore,
    { clockResets }: StoredIndex,
    request: ReadableRequest,
  ): Promise<Step> {
    const { entry, kind } = request;
    const { state } = entry;
    const now = this.options.now();
    const attempt = { lastAttemptAtMs: now, clockResets };
    const send = async (claimed: StoredEntry, isRepeat: boolean): Promise<SendStep> => {
      await writeEntry(keyValues, request.id, claimed);
      return { action: 'send', request: { ...request, entry: claimed }, attempt, isRepeat };
    };
    const first: StoredState = { name: 'uncertain', firstAttemptAtMs: now, ...attempt };
    if (state.name === 'waiting' || state.name === 'refused') {
      return send({ ...entry, state: first }, false);
    }
    const isClockKnown = state.clockResets === clockResets;
    if (state.name === 'uncertain' && isClockKnown) {
      const isInTime = now - state.firstAttemptAtMs < this.options.repeatForMs;
      if (isInTime) return send({ ...entry, state: { ...state, ...attempt } }, true);
    }
    if (kind.repeatable === 'by-id') {
      return send({ ...entry, key: this.options.keyFactory(), state: first }, true);
    }
    const cause: UnknownCause = state.name === 'unknown' ? state.cause : { reason: 'too-late' };
    const ageMs = isClockKnown ? ageOf(state, now) : undefined;
    return { action: 'ask', request, attempt: state, cause, ageMs };
  }

  private change<Result>(
    work: (keyValues: KeyValueStore, index: StoredIndex) => Promise<Result>,
  ): Promise<Result> {
    return this.options.storage.withTransaction(async ({ keyValues }) =>
      work(keyValues, withTimeSeen(await readIndex(keyValues), this.options.now())),
    );
  }

  private async read(
    keyValues: KeyValueStore,
    position: RequestPosition,
  ): Promise<ReadableRequest | undefined> {
    const entry = await readEntry(keyValues, position.id);
    const kind = entry && this.options.kinds.get(entry.kind);
    if (entry === undefined || kind === undefined || entry.version > kind.version) return undefined;
    const body = decodeBody(kind, entry.body, entry.version);
    return body === undefined ? undefined : { ...position, entry, kind, body };
  }
}

/** A `decode` that throws can't read the body either. */
export function decodeBody(kind: AnyKind, value: JsonValue, version: number): unknown {
  try {
    return kind.decode(value, version);
  } catch {
    return undefined;
  }
}

/** `undefined` when the clock was set back since the attempt. */
export function ageOf({ lastAttemptAtMs }: LastAttempt, now: number): number | undefined {
  const age = now - lastAttemptAtMs;
  return age < -CLOCK_TOLERANCE_MS ? undefined : Math.max(0, age);
}

function withTimeSeen(index: StoredIndex, now: number): StoredIndex {
  if (now >= index.latestSeenMs - CLOCK_TOLERANCE_MS) {
    return { ...index, latestSeenMs: Math.max(now, index.latestSeenMs) };
  }
  return { ...index, latestSeenMs: now, clockResets: index.clockResets + 1 };
}

async function remove(
  keyValues: KeyValueStore,
  index: StoredIndex,
  ids: readonly string[],
): Promise<void> {
  for (const id of ids) await deleteEntry(keyValues, id);
  const entries = index.entries.filter((entry) => !ids.includes(entry.id));
  await writeIndex(keyValues, { ...index, entries });
}

function shown(
  { id, lane }: RequestPosition,
  request: ReadableRequest | undefined,
): QueuedRequest<AnyBodies> {
  if (request === undefined) return { id, lane, state: 'unreadable' };
  const { body, entry } = request;
  const { addedAtMs, kind, state } = entry;
  const fields = { id, lane, kind, body, addedAtMs };
  switch (state.name) {
    case 'refused':
      return { ...fields, state: 'refused', ...state.refusal };
    case 'unknown':
      return { ...fields, state: 'unknown', cause: state.cause };
    case 'waiting':
    case 'uncertain':
      return { ...fields, state: state.name };
  }
}

/** Counts every request of the partition that the server has not accepted, also refused and unreadable ones. */
export function countUnsentRequests(storage: RequestStorage): Promise<number> {
  return storage.withTransaction(
    async ({ keyValues }) => (await readIndex(keyValues)).entries.length,
  );
}
