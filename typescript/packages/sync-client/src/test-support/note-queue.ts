import { randomUUID } from 'node:crypto';

import { InMemoryStore, type StoredRecord } from '@baukit/data-contracts';
import { isRecord, isString } from '@baukit/type-guards';

import {
  createRequestQueue,
  type AskedRequestKind,
  type RequestQueue,
  type RequestQueueOptions,
} from '../requests.js';

export interface Note {
  readonly text: string;
}
export interface Bodies {
  readonly note: Note;
}

const kind: AskedRequestKind<Note> = {
  version: 1,
  decode: (value) =>
    isRecord(value) && isString(value['text']) && value['text'] !== ''
      ? { text: value['text'] }
      : undefined,
  send: () => Promise.resolve(),
  isApplied: () => Promise.resolve('unknown'),
};

export type NoteQueue = RequestQueue<Bodies>;

interface Opened {
  readonly queue: NoteQueue;
  readonly storage: InMemoryStore<StoredRecord>;
  /** The states of the list, or the snapshot while there is no list. */
  readonly states: () => unknown;
}

export function open(
  overrides: Partial<AskedRequestKind<Note>> = {},
  options: Partial<RequestQueueOptions<Bodies>> = {},
): Opened {
  const storage = new InMemoryStore<StoredRecord>();
  const queue = createRequestQueue<Bodies>({
    storage,
    partition: randomUUID(),
    account: { subject: 'profile-a', tokenSubject: undefined },
    currentSubject: () => 'profile-a',
    kinds: { note: { ...kind, ...overrides } },
    repeatForMs: 1000,
    ...options,
  });
  const states = () => {
    const snapshot = queue.getSnapshot();
    return snapshot.status === 'ready' ? snapshot.requests.map(({ state }) => state) : snapshot;
  };
  return { queue, storage, states };
}

export const note = { kind: 'note', body: { text: 'hello' } } as const;
