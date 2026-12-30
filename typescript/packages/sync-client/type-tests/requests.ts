import { InMemoryStore } from '@baukit/data-contracts';
import {
  countUnsentRequests,
  createRequestQueue,
  type ByIdRequestKind,
  type RequestKind,
  type RequestStorage,
} from '@baukit/sync-client/requests';

interface Bodies {
  readonly note: { readonly text: string };
  readonly vote: { readonly score: number };
}

const note: RequestKind<Bodies['note'], { readonly revision: number }> = {
  version: 1,
  decode: () => ({ text: 'hello' }),
  send: () => Promise.resolve({ revision: 1 }),
  isApplied: (_request, { lastAttemptAgeMs }) =>
    Promise.resolve(lastAttemptAgeMs === undefined ? 'unknown' : 'applied'),
  onSent: (_request, result) => {
    result?.revision.toFixed();
  },
};
const vote: ByIdRequestKind<Bodies['vote']> = {
  version: 1,
  repeatable: 'by-id',
  decode: () => ({ score: 1 }),
  send: () => Promise.resolve(),
};

const storage: RequestStorage = new InMemoryStore();
const queue = createRequestQueue<Bodies>({
  storage,
  partition: 'partition',
  account: { subject: 'profile', tokenSubject: undefined },
  currentSubject: () => 'profile',
  kinds: { note, vote },
  repeatForMs: 1000,
});
const id: Promise<string> = queue.add({ kind: 'vote', body: { score: 1 } });
// @ts-expect-error -- a body belongs to its kind
const wrongBody = queue.add({ kind: 'vote', body: { text: 'hello' } });
// @ts-expect-error -- a kind either asks or repeats by ID
const both: RequestKind<Bodies['note']> = { ...note, repeatable: 'by-id' };

const snapshot = queue.getSnapshot();
const texts =
  snapshot.status === 'ready'
    ? snapshot.requests.map((request) =>
        request.state !== 'unreadable' && request.kind === 'note' ? request.body.text : '',
      )
    : [];
const unsent: Promise<number> = countUnsentRequests(storage);

export { both, id, texts, unsent, wrongBody };
