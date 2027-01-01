import { InMemoryStore } from '@baukit/data-contracts';
import {
  countUnsentRequests,
  createRequestQueue,
  type AskedRequestKind,
  type ByIdRequestKind,
  type RequestKind,
  type RequestOutcome,
  type RequestStorage,
  type SentRequest,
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
const id = queue.add({ kind: 'vote', body: { score: 1 } }) satisfies Promise<string>;
type Fits<Value, Target> = Value extends Target ? true : false;
interface VoteWithText {
  readonly kind: 'vote';
  readonly body: Bodies['note'];
}
const isWrongBodyAccepted: Fits<VoteWithText, Parameters<typeof queue.add>[0]> = false;
type AsksAndRepeats = Omit<AskedRequestKind<Bodies['note']>, 'repeatable'> & {
  readonly repeatable: 'by-id';
};
const isBothAccepted: Fits<AsksAndRepeats, RequestKind<Bodies['note']>> = false;

const typed = createRequestQueue<Bodies, { note: { readonly revision: number }; vote: unknown }>({
  storage,
  partition: 'partition',
  account: { subject: 'profile', tokenSubject: undefined },
  currentSubject: () => 'profile',
  kinds: { note, vote },
  repeatForMs: 1000,
});
const outcome: Promise<RequestOutcome<{ readonly revision: number }>> = typed.addAndSend({
  kind: 'note',
  body: { text: 'hello' },
});
const isWrongSendAccepted: Fits<VoteWithText, SentRequest<Bodies, 'vote'>> = false;

const snapshot = queue.getSnapshot();
const texts =
  snapshot.status === 'ready'
    ? snapshot.requests.map((request) =>
        request.state !== 'unreadable' && request.kind === 'note' ? request.body.text : '',
      )
    : [];
const unsent = countUnsentRequests(storage) satisfies Promise<number>;

export { id, isBothAccepted, isWrongBodyAccepted, isWrongSendAccepted, outcome, texts, unsent };
