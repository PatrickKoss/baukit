import {
  traceSinkFromEnv,
  type TraceMap,
  TraceRun,
  type TraceSink,
} from '@baukit/trace-validation';
import fc from 'fast-check';
import { expect, it } from 'vitest';

import {
  createRevisionedWriteQueue,
  type RevisionedWriteRequest,
  type RevisionedWriteResult,
} from './revisioned-writes.js';

const RUNS = 100;

type EmitEvent = (event: string, args: TraceMap, state: TraceMap) => void;
type Request = RevisionedWriteRequest<string, string, number, number>;
type Answer = Exclude<RevisionedWriteResult<number, null>, { readonly kind: 'rejected' }>;

/** The server of models/ClientSyncBase: one row, and it knows an edit that comes again. */
class Server {
  private readonly applied = new Map<number, number>();
  public revision = 0;
  public revisionOfOthers = 0;

  public writeOfAnotherDevice(): void {
    this.revision += 1;
    this.revisionOfOthers = this.revision;
  }

  public decide(edit: number, expectedRevision: number): Answer {
    const known = this.applied.get(edit);
    if (known !== undefined) return { kind: 'accepted', revision: known };
    if (expectedRevision !== this.revision) {
      return { kind: 'conflict', currentRevision: this.revision, conflict: null };
    }
    this.revision += 1;
    this.applied.set(edit, this.revision);
    return { kind: 'accepted', revision: this.revision };
  }
}

interface Exchange {
  readonly edit: number;
  readonly answer: Answer;
  readonly deliver: () => void;
  readonly lose: () => void;
}

interface Seen {
  repeated: number;
  replacedBehindSent: number;
  conflictsWithWaitingEdit: number;
  resets: number;
  sentAfterAccepted: number;
}

/** One device. An edit is its number, and the queue holds nothing else. */
class Device {
  private readonly server = new Server();
  private readonly queue = createRevisionedWriteQueue<string, string, number, number, null>({
    initial: { scope: 'account', document: 'row', acknowledgedRevision: 0 },
    write: (request) => this.write(request),
  });
  private readonly sawRevision = [0];
  /** Edits that replaced a version their author had not seen, or were refused without one. */
  public readonly wrongAnswers: number[] = [];
  private edits = 0;
  private handedOver = 0;
  private open: Exchange | undefined;
  private logOutcome: (() => void) | undefined;

  public constructor(
    private readonly log: EmitEvent,
    private readonly seen: Seen,
  ) {
    this.queue.subscribe(() => {
      const logOutcome = this.logOutcome;
      this.logOutcome = undefined;
      logOutcome?.();
    });
  }

  /** What the queue shows. Its snapshot names no value in flight, only the request does. */
  private shown(): { base: number; sent: number; next: number; conflict: number } {
    const { acknowledgedRevision, conflict, status, uncertain, unsent } = this.queue.getSnapshot();
    return {
      base: acknowledgedRevision,
      sent: status === 'writing' ? this.handedOver : (uncertain?.value ?? 0),
      next: unsent?.value ?? 0,
      conflict: conflict?.currentRevision ?? 0,
    };
  }

  private write({ value, expectedRevision, afterUnknownOutcome }: Request): Promise<Answer> {
    this.handedOver = value;
    if (afterUnknownOutcome) this.seen.repeated += 1;
    const isUnseen = this.server.revisionOfOthers > (this.sawRevision[value] ?? 0);
    const answer = this.server.decide(value, expectedRevision);
    if (!afterUnknownOutcome && isUnseen !== (answer.kind === 'conflict')) {
      this.wrongAnswers.push(value);
    }
    const promise = new Promise<Answer>((resolve, reject) => {
      this.open = {
        edit: value,
        answer,
        deliver: () => {
          resolve(answer);
        },
        lose: () => {
          reject(new Error('The answer got lost.'));
        },
      };
    });
    const state = { ...this.shown(), rev: this.server.revision };
    this.log('Submit', { base: expectedRevision, edit: value }, state);
    return promise;
  }

  public edit(): void {
    const { sent, next } = this.shown();
    if (sent !== 0 && next !== 0) this.seen.replacedBehindSent += 1;
    this.edits += 1;
    this.sawRevision.push(this.queue.getSnapshot().acknowledgedRevision);
    this.queue.enqueue(this.edits);
    this.log('Edit', { edit: this.edits }, this.shown());
  }

  public writeElsewhere(): void {
    this.server.writeOfAnotherDevice();
    this.log('ServerWrite', {}, { rev: this.server.revision });
  }

  public flush(): void {
    void this.queue.flush();
  }

  public retry(): void {
    void this.queue.retry();
  }

  public deliver(): void {
    const exchange = this.takeOpen();
    if (exchange === undefined) return;
    const { edit, answer } = exchange;
    const waits = this.shown().next !== 0;
    if (answer.kind === 'accepted') {
      if (waits) this.seen.sentAfterAccepted += 1;
      this.logNext('Settle', { edit, rev: answer.revision });
    } else {
      if (waits) this.seen.conflictsWithWaitingEdit += 1;
      this.logNext('Conflict', { edit, rev: answer.currentRevision });
    }
    exchange.deliver();
  }

  public lose(): void {
    const exchange = this.takeOpen();
    if (exchange === undefined) return;
    this.logNext('Lose', { edit: exchange.edit });
    exchange.lose();
  }

  public resetAfterConflict(): void {
    const { conflict, document, scope } = this.queue.getSnapshot();
    if (conflict === null) return;
    this.seen.resets += 1;
    this.queue.reset({ scope, document, acknowledgedRevision: conflict.currentRevision });
    this.log('Reset', {}, this.shown());
  }

  private takeOpen(): Exchange | undefined {
    const exchange = this.open;
    this.open = undefined;
    return exchange;
  }

  /** The queue publishes the outcome before it sends the edit behind it. */
  private logNext(event: string, args: TraceMap): void {
    this.logOutcome = () => {
      this.log(event, args, this.shown());
    };
  }
}

const commands = {
  edit: (device: Device) => {
    device.edit();
  },
  elsewhere: (device: Device) => {
    device.writeElsewhere();
  },
  flush: (device: Device) => {
    device.flush();
  },
  deliver: (device: Device) => {
    device.deliver();
  },
  lose: (device: Device) => {
    device.lose();
  },
  retry: (device: Device) => {
    device.retry();
  },
  reset: (device: Device) => {
    device.resetAfterConflict();
  },
};

const command = fc.oneof(
  { weight: 5, arbitrary: fc.constant(commands.edit) },
  { weight: 1, arbitrary: fc.constant(commands.elsewhere) },
  { weight: 4, arbitrary: fc.constant(commands.flush) },
  { weight: 4, arbitrary: fc.constant(commands.deliver) },
  { weight: 2, arbitrary: fc.constant(commands.lose) },
  { weight: 3, arbitrary: fc.constant(commands.retry) },
  { weight: 2, arbitrary: fc.constant(commands.reset) },
);

function emitter(sink: TraceSink): EmitEvent {
  return (event, args, state) => {
    sink.emit({ model: 'ClientSyncBase', node: 'device', event, args, state });
  };
}

it('sends each edit on the revision its author saw, whatever happens to the answers', async () => {
  let run = 0;
  const seen: Seen = {
    repeated: 0,
    replacedBehindSent: 0,
    conflictsWithWaitingEdit: 0,
    resets: 0,
    sentAfterAccepted: 0,
  };
  await fc.assert(
    fc.asyncProperty(
      fc.array(command, { minLength: 20, maxLength: 60, size: 'max' }),
      async (steps) => {
        run += 1;
        const sink = traceSinkFromEnv(new TraceRun('revisioned_writes', run));
        const device = new Device(emitter(sink), seen);
        for (const step of steps) {
          step(device);
          await new Promise<void>((resolve) => setImmediate(resolve));
        }
        sink.finish();
        expect(device.wrongAnswers).toEqual([]);
      },
    ),
    { numRuns: RUNS },
  );
  for (const [situation, times] of Object.entries(seen)) {
    expect(times, situation).toBeGreaterThan(0);
  }
});
