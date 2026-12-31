import {
  IDEMPOTENCY_KEY_HEADER,
  createApiFetch,
  type AccountBoundFetch,
  type ExpectedAccount,
} from '@baukit/api-runtime';
import { isRecord, isString } from '@baukit/type-guards';

import {
  conformanceToken,
  ConformanceServer,
  DAY_MS,
  type PostHandler,
} from './conformance-server.js';
import { FaultyStorage, type RequestConformanceStore } from './conformance-storage.js';
import type {
  AppliedAnswer,
  ByIdRequestKind,
  QueuedRequest,
  RequestKind,
  RequestOutcome,
  RequestQueue,
  RequestQueueOptions,
} from './contracts.js';
import { createRequestQueue } from './queue.js';

/** One device whose partitions survive a restart of the app. */
export interface RequestConformanceDevice {
  /** Opens a partition, or creates it. */
  open(partition: string): Promise<RequestConformanceStore>;
  /** Deletes a closed partition. Deleting a missing one succeeds. */
  erase(partition: string): Promise<void>;
  /** Removes everything after the case. */
  dispose?(): Promise<void>;
}

export interface RequestQueueConformanceAdapter {
  createDevice(): Promise<RequestConformanceDevice>;
}

export type RequestQueueConformanceTestCase = Readonly<{
  name: string;
  run: () => Promise<void>;
}>;

export type Scenario = (world: ConformanceWorld) => Promise<void>;

export function scenario(name: string, run: Scenario): [string, Scenario] {
  return [name, run];
}

export interface NoteKinds {
  readonly note: { readonly text: string };
}

export const REPEAT_FOR_MS = 7 * DAY_MS;
const PARTITION = 'partition-a';
export const ACCOUNT_A: ExpectedAccount = { subject: 'profile-a', tokenSubject: 'login-a' };
export const ACCOUNT_B: ExpectedAccount = { subject: 'profile-b', tokenSubject: 'login-b' };

export function assert(condition: boolean, message: string): asserts condition {
  if (!condition) throw new Error(`Request queue conformance: ${message}`);
}

export function assertEqual(actual: unknown, expected: unknown, what: string): void {
  const [left, right] = [JSON.stringify(actual), JSON.stringify(expected)];
  assert(left === right, `${what} is ${left}, expected ${right}`);
}

export async function rejection(work: Promise<unknown>): Promise<unknown> {
  try {
    await work;
  } catch (error) {
    return error;
  }
  throw new Error('Request queue conformance: a rejection was expected.');
}

export interface AppOptions {
  readonly partition?: string;
  readonly account?: ExpectedAccount;
  readonly version?: number;
  readonly repeatable?: 'by-id';
  readonly onSent?: (id: string) => void | Promise<void>;
  readonly reportError?: (error: unknown) => void;
}

/** One running app with the queue over an open partition. */
export class ConformanceApp {
  /** The IDs that `onSent` got. */
  readonly sent: string[] = [];
  /** What `isApplied` got as the age of the last attempt. */
  readonly ages: (number | undefined)[] = [];
  readonly queue: RequestQueue<NoteKinds>;
  readonly storage: FaultyStorage;

  constructor(
    private readonly world: ConformanceWorld,
    readonly store: RequestConformanceStore,
    options: AppOptions,
  ) {
    this.storage = new FaultyStorage(store);
    const queueOptions: RequestQueueOptions<NoteKinds> = {
      storage: this.storage,
      partition: options.partition ?? PARTITION,
      account: options.account ?? ACCOUNT_A,
      currentSubject: () => world.session?.subject,
      kinds: { note: this.noteKind(options) },
      repeatForMs: REPEAT_FOR_MS,
      isOffline: () => world.isOffline,
      now: () => world.deviceNow,
      ...(options.reportError && { reportError: options.reportError }),
    };
    this.queue = createRequestQueue(queueOptions);
  }

  add(text: string, lane?: string): Promise<string> {
    return this.queue.add({ kind: 'note', body: { text }, ...(lane !== undefined && { lane }) });
  }

  addAndSend(
    text: string,
    options: { readonly lane?: string; readonly signal?: AbortSignal } = {},
  ): Promise<RequestOutcome> {
    return this.queue.addAndSend({ kind: 'note', body: { text }, ...options });
  }

  /** Resolves when the list was read. */
  ready(): Promise<void> {
    return untilRead(this.queue);
  }

  /** Runs and keeps the rejection, as the scheduler does. */
  async run(): Promise<unknown> {
    try {
      await this.queue.run();
    } catch (error) {
      return error;
    }
    return undefined;
  }

  requests(): readonly QueuedRequest<NoteKinds>[] {
    const snapshot = this.queue.getSnapshot();
    assert(snapshot.status === 'ready', `the snapshot is ${snapshot.status}, expected ready`);
    return snapshot.requests;
  }

  states(): readonly string[] {
    return this.requests().map((request) => request.state);
  }

  /** The process ends now. Nothing that still runs reaches the storage. */
  crash(): never {
    this.storage.isDead = true;
    throw new TypeError('The process ended.');
  }

  async stop(): Promise<void> {
    this.storage.isDead = true;
    await this.queue.close();
    await this.store.close();
  }

  private noteKind(options: AppOptions): RequestKind<{ readonly text: string }> {
    const callApi = this.world.fetch;
    const shared: Omit<ByIdRequestKind<NoteKinds['note']>, 'repeatable'> = {
      version: options.version ?? 1,
      decode: (value) =>
        isRecord(value) && isString(value['text']) ? { text: value['text'] } : undefined,
      send: async ({ id, body }, { key, signal, account }) => {
        const response = await callApi('/notes', {
          method: 'POST',
          body: JSON.stringify({ id, ...body }),
          headers: { [IDEMPOTENCY_KEY_HEADER]: key, 'content-type': 'application/json' },
          signal,
          expectedAccount: account,
        });
        return (await response.json()) as unknown;
      },
      onSent: ({ id }) => {
        this.sent.push(id);
        return options.onSent?.(id);
      },
    };
    if (options.repeatable !== undefined) return { ...shared, repeatable: options.repeatable };
    return {
      ...shared,
      isApplied: async ({ id }, { signal, account, lastAttemptAgeMs }) => {
        this.ages.push(lastAttemptAgeMs);
        const response = await callApi(`/notes/${id}`, { signal, expectedAccount: account });
        const answer: unknown = await response.json();
        return isRecord(answer) ? (answer['answer'] as AppliedAnswer) : 'unknown';
      },
    };
  }
}

/** A device, a server and the session, with their clocks. */
export class ConformanceWorld {
  readonly server = new ConformanceServer();
  session: ExpectedAccount | undefined = ACCOUNT_A;
  isOffline = false;
  /** How far the clock of the device is ahead of the one of the server. */
  clockError = 0;
  readonly fetch: AccountBoundFetch;

  constructor(readonly device: RequestConformanceDevice) {
    this.fetch = createApiFetch({
      baseUrl: 'https://api.example.test',
      environment: 'test',
      retry: false,
      fetch: this.server.fetch,
      sessionSubject: () => this.session?.subject,
      tokenProvider: () => Promise.resolve(conformanceToken(this.session?.tokenSubject ?? '')),
    });
  }

  get deviceNow(): number {
    return this.server.now + this.clockError;
  }

  /** Real time that passes for the device and the server. */
  wait(milliseconds: number): void {
    this.server.now += milliseconds;
  }

  async openApp(options: AppOptions = {}): Promise<ConformanceApp> {
    const app = new ConformanceApp(this, await this.device.open(PARTITION), options);
    await app.ready();
    return app;
  }

  /** Ends the process and starts the app again over the same files. */
  async restart(app: ConformanceApp, options: AppOptions = {}): Promise<ConformanceApp> {
    await app.stop();
    return this.openApp(options);
  }

  async inApp(work: (app: ConformanceApp) => Promise<void>, options?: AppOptions): Promise<void> {
    const app = await this.openApp(options);
    try {
      await work(app);
    } finally {
      await app.stop();
    }
  }
}

/** Two queues over one open partition, as two screens or two tabs have them. */
export async function openTwo(world: ConformanceWorld): Promise<[ConformanceApp, ConformanceApp]> {
  const first = await world.openApp();
  const second = new ConformanceApp(world, first.store, {});
  await second.ready();
  return [first, second];
}

export function signal(): { readonly reached: Promise<void>; readonly reach: () => void } {
  let reach: () => void = () => undefined;
  const reached = new Promise<void>((resolve) => {
    reach = resolve;
  });
  return { reached, reach };
}

function untilRead(queue: RequestQueue<NoteKinds>): Promise<void> {
  return new Promise((resolve) => {
    const stop = queue.subscribe(check);
    function check(): void {
      if (queue.getSnapshot().status === 'loading') return;
      stop();
      resolve();
    }
    check();
  });
}

export const loseAnswer: PostHandler = (commit) => {
  commit();
  throw new TypeError('The connection was lost.');
};

export const loseRequest: PostHandler = () => {
  throw new TypeError('The connection was lost.');
};
