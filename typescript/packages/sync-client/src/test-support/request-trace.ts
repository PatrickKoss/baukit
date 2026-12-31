import { AsyncLocalStorage } from 'node:async_hooks';

import type { KeyValueStore } from '@baukit/data-contracts';

import type { SyncConformanceTraceRecord, SyncConformanceTraceSink } from '../conformance-trace.js';
import type { AppliedAnswer } from '../requests/contracts.js';
import type { RequestConformanceStore } from '../requests/conformance-storage.js';
import { readEntry, readIndex, type StoredEntry } from '../requests/stored.js';

const MODEL = 'RequestQueue';
const ENTRY_PREFIX = 'baukit.requests/entry/';

export type TabName = 'a' | 'b';

type TraceMap = SyncConformanceTraceRecord['args'];

type OutcomeEvent = 'HearOk' | 'HearRefusal' | 'NeverLeft';
type TabEvent =
  | 'TakeTurn'
  | 'EndRun'
  | 'Send'
  | 'CallSend'
  | 'HearRefusalOfRepeat'
  | 'HearExpired'
  | 'Ask'
  | 'Withdraw';
type WorldEvent = 'Commit' | 'Refuse' | 'SayExpired' | 'Lose' | 'Expire' | 'Forget';
type RequestEvent = OutcomeEvent | TabEvent | WorldEvent;

interface Send {
  readonly id: number;
  isOnItsWay: boolean;
}

interface Question {
  readonly place: number;
  readonly before?: 'HearRefusalOfRepeat' | 'HearExpired' | undefined;
  readonly said: AppliedAnswer;
}

/** What a tab did in its turn and has not stored the outcome of. */
interface Turn {
  send?: Send | undefined;
  question?: Question | undefined;
}

interface Actor {
  readonly tab: TabName;
  readonly isUser: boolean;
  readonly turn: Turn;
}

/** The time of a key counts from here. */
interface FirstSend {
  readonly key: number;
  readonly atMs: number;
}

interface Line {
  readonly node: string;
  readonly event: RequestEvent;
  readonly args: TraceMap;
  readonly state: TraceMap;
}

export type Locks = Pick<LockManager, 'request'>;

/**
 * Writes down what two tabs do with one stored request, as the storage, the lock and the network see it. The
 * request is there before the first line.
 */
export class RequestTrace {
  private readonly actors = new AsyncLocalStorage<Actor>();
  private readonly lines: Line[][] = [];
  private readonly keys: string[] = [];
  private readonly expiredSends = new Set<number>();
  private entry: StoredEntry | undefined;
  private keySentAt: FirstSend | undefined;
  private last = 'missing';
  private sends = 0;
  private turns = 0;

  /** Every step that `work` causes belongs to `tab`. */
  act<Result>(tab: TabName, work: () => Result, isUser = false): Result {
    return this.actors.run({ tab, isUser, turn: {} }, work);
  }

  get isTurnTaken(): boolean {
    return this.turns > 0;
  }

  /** The first send with the newest key, or `undefined` when none can have left. */
  get firstSend(): FirstSend | undefined {
    return this.keySentAt;
  }

  /** The stored state of the request, and how it left the list after that. */
  get outcome(): string {
    return this.last;
  }

  /** Keys are numbered in the order the storage got them. 0 was never stored. */
  numberOf(key: string): number {
    return this.keys.indexOf(key) + 1;
  }

  log(node: string, event: RequestEvent, args: TraceMap, state: TraceMap = {}): void {
    if (event === 'SayExpired' && typeof args['send'] === 'number') {
      this.expiredSends.add(args['send']);
    }
    this.lines.push([{ node, event, args, state }]);
  }

  /** Emits the run to a `TraceSink` from `@baukit/trace-validation`. */
  write(sink: SyncConformanceTraceSink): void {
    for (const line of this.lines.flat()) sink.emit({ model: MODEL, ...line });
    sink.finish();
  }

  /** A turn starts when the browser grants the lock and ends when its holder lets go. */
  watchLocks(locks: LockManager): Locks {
    return {
      request: (name: string, options: unknown, callback?: LockGrantedCallback<unknown>) => {
        const { tab, isUser } = this.actor();
        return locks.request(name, options as LockOptions, (lock) =>
          this.actors.run({ tab, isUser, turn: {} }, async () => {
            this.turns += 1;
            this.log(tab, 'TakeTurn', { tab });
            try {
              return await callback?.(lock);
            } finally {
              this.endTurn(this.actor());
            }
          }),
        );
      },
    };
  }

  watchStore(store: RequestConformanceStore): RequestConformanceStore {
    return {
      close: () => store.close(),
      withTransaction: async (operation) => {
        const actor = this.actors.getStore();
        const change: { isEntry: boolean; entry?: StoredEntry | undefined } = { isEntry: false };
        const result = await store.withTransaction(async ({ keyValues }) => {
          const watched = watchEntries(keyValues, () => {
            change.isEntry = true;
          });
          const answer = await operation({ keyValues: watched });
          if (change.isEntry) change.entry = await onlyEntry(keyValues);
          return answer;
        });
        if (change.isEntry) this.entryStored(actor, change.entry);
        return result;
      },
    };
  }

  /** The app got the request and its key, and nothing left the device yet. */
  handOver(key: string): void {
    const { tab } = this.actor();
    this.log(tab, 'CallSend', { key: this.numberOf(key), tab });
  }

  /** The request of this tab leaves the device. Resolves to the number of its send. */
  putOnItsWay(): number {
    const { send } = this.actor().turn;
    if (send === undefined) return 0;
    send.isOnItsWay = true;
    return send.id;
  }

  /**
   * The server answers a question of this tab now. The answer counts only once the tab stored what follows
   * from it, so the lines get their content then and keep this place.
   */
  answerQuestion(): (said: AppliedAnswer) => void {
    const { turn } = this.actor();
    const place = this.lines.push([]) - 1;
    const before = this.beforeQuestion(turn.send);
    return (said) => {
      turn.question = { place, before, said };
    };
  }

  private beforeQuestion(send: Send | undefined): Question['before'] {
    if (send === undefined) return undefined;
    return this.expiredSends.has(send.id) ? 'HearExpired' : 'HearRefusalOfRepeat';
  }

  private actor(): Actor {
    const actor = this.actors.getStore();
    if (actor === undefined) throw new Error('A step belongs to no tab.');
    return actor;
  }

  private endTurn({ tab, turn }: Actor): void {
    this.turns -= 1;
    this.log(tab, 'EndRun', { tab });
    const { send } = turn;
    if (send?.isOnItsWay === false) this.log('network', 'Lose', { send: send.id });
  }

  private entryStored(actor: Actor | undefined, entry: StoredEntry | undefined): void {
    const isNew = this.keys.length === 0;
    this.entry = entry;
    if (entry !== undefined && !this.keys.includes(entry.key)) this.keys.push(entry.key);
    if (entry?.state.name === 'waiting') this.keySentAt = undefined;
    if (entry?.state.name === 'uncertain') {
      this.keySentAt = { key: this.numberOf(entry.key), atMs: entry.state.firstAttemptAtMs };
    }
    this.last = entry?.state.name ?? (actor?.isUser === true ? 'withdrawn' : 'done');
    if (isNew) return;
    if (actor === undefined) throw new Error('A change of the list belongs to no tab.');
    if (actor.isUser) this.log(actor.tab, 'Withdraw', {}, this.state());
    else this.outcomeStored(actor);
  }

  private outcomeStored({ tab, turn }: Actor): void {
    const { question } = turn;
    const state = this.state();
    if (question === undefined && this.entry?.state.name === 'uncertain') {
      this.sends += 1;
      turn.send = { id: this.sends, isOnItsWay: false };
      this.log(tab, 'Send', { send: this.sends, tab }, state);
      return;
    }
    if (question === undefined) {
      this.log(tab, eventWithoutQuestion(this.entry), { tab }, state);
    } else {
      const { place, said, before } = question;
      const ask: Line = { node: tab, event: 'Ask', args: { said, tab }, state };
      const heard: Line | undefined =
        before === undefined ? undefined : { node: tab, event: before, args: { tab }, state: {} };
      this.lines[place] = heard === undefined ? [ask] : [heard, ask];
    }
    turn.send = undefined;
    turn.question = undefined;
  }

  private state(): TraceMap {
    const key = this.entry === undefined ? this.keys.length : this.numberOf(this.entry.key);
    const fields = { key, state: this.last };
    const state = this.entry?.state;
    return state?.name === 'unknown' ? { ...fields, cause: state.cause.reason } : fields;
  }
}

function eventWithoutQuestion(entry: StoredEntry | undefined): OutcomeEvent {
  if (entry === undefined) return 'HearOk';
  return entry.state.name === 'waiting' ? 'NeverLeft' : 'HearRefusal';
}

function watchEntries(keyValues: KeyValueStore, onChange: () => void): KeyValueStore {
  const report = (key: string) => {
    if (key.startsWith(ENTRY_PREFIX)) onChange();
  };
  return {
    get: (key) => keyValues.get(key),
    clear: () => keyValues.clear(),
    clearPrefix: (prefix) => keyValues.clearPrefix(prefix),
    set: (key, value) => {
      report(key);
      return keyValues.set(key, value);
    },
    delete: (key) => {
      report(key);
      return keyValues.delete(key);
    },
  };
}

async function onlyEntry(keyValues: KeyValueStore): Promise<StoredEntry | undefined> {
  const [position] = (await readIndex(keyValues)).entries;
  return position && readEntry(keyValues, position.id);
}
