import type { ExpectedAccount } from '@baukit/api-runtime';
import type { KeyValueStore, MaybePromise, Transaction } from '@baukit/data-contracts';

/** The store of one account partition. Every `TransactionalStorageStore` fits. */
export type RequestStorage = Transaction<{ readonly keyValues: KeyValueStore }>;

/** What `send` and `isApplied` get of a request. */
export interface StoredRequest<Body> {
  /** Stays the same for the whole life of the request, also when it gets a new key. */
  readonly id: string;
  readonly body: Body;
}

interface CallContext {
  /** Ends when the time limit passes, the run is aborted or the queue closes. Pass it to `fetch`. */
  readonly signal: AbortSignal;
  /** Pass it to the fetch of `@baukit/api-runtime` as `expectedAccount`. */
  readonly account: ExpectedAccount;
}

export interface AskContext extends CallContext {
  /**
   * Milliseconds since the queue last handed the request to `send`. `undefined` when the clock was set back
   * since then. A clock that was set forward makes it too large, so let the server decide where you can.
   */
  readonly lastAttemptAgeMs: number | undefined;
}

export interface SendContext extends CallContext {
  /** Goes into the `Idempotency-Key` header. */
  readonly key: string;
}

/**
 * Whether the effect of a request is there. Answer `unknown` when you can't tell, also when the server may
 * still work on the first attempt.
 */
export type AppliedAnswer = 'applied' | 'not-applied' | 'unknown';

interface KindFields<Body, Result> {
  /** Raise it when the stored body changes its shape. */
  readonly version: number;
  /**
   * Reads a stored body. `version` is the one that wrote it and never newer than yours. Return
   * `undefined` for a body you can't read. The request then stays stored as `unreadable`.
   */
  decode(value: unknown, version: number): Body | undefined;
  /**
   * Sends the request once. Let the errors of `@baukit/api-runtime` through, because the queue reads from
   * them whether the server refused the request or can have done it.
   * A `SyncRateLimitError` of your own ends only the lane and tells the scheduler when to come back.
   */
  send(request: StoredRequest<Body>, context: SendContext): Promise<Result>;
  /**
   * Runs at most once, after the request left the list, for example to load a view again. A crash can skip
   * it. `result` is `undefined` when `isApplied` found the effect. The queue doesn't wait for it.
   */
  onSent?(request: StoredRequest<Body>, result: Result | undefined): MaybePromise<void>;
}

/** The server forgets the key of a request some day, so the queue asks before it uses a new key. */
export interface AskedRequestKind<Body, Result = unknown> extends KindFields<Body, Result> {
  readonly repeatable?: undefined;
  /**
   * Reads from the server whether the effect is there. The queue asks when a repeat isn't safe or was
   * refused, and each run asks again after `unknown`. Reject with a `SyncRateLimitError` when you know the
   * time of a better answer. The request keeps its state.
   */
  isApplied(request: StoredRequest<Body>, context: AskContext): Promise<AppliedAnswer>;
}

/**
 * The server recognises the `id` of a request for ever, for example as a primary key. The queue then
 * repeats it at any time, with a new key once the old one is of no use. `send` must treat the answer
 * "this ID already exists" as success, because any other 4xx refuses the request.
 */
export interface ByIdRequestKind<Body, Result = unknown> extends KindFields<Body, Result> {
  readonly repeatable: 'by-id';
  readonly isApplied?: undefined;
}

/** One type of request that may wait. */
export type RequestKind<Body, Result = unknown> =
  AskedRequestKind<Body, Result> | ByIdRequestKind<Body, Result>;

/** The status and code of the answer that refused a request. */
export interface Refusal {
  readonly status: number;
  readonly code?: string;
}

/**
 * What `isApplied` has to settle. `refused`: the server refused a repeat, and an earlier attempt can have
 * worked. `too-late`: `repeatForMs` passed, the clock was set back or the server no longer has the answer.
 */
export type UnknownCause =
  ({ readonly reason: 'refused' } & Refusal) | { readonly reason: 'too-late' };

export type QueuedRequestState =
  /** Never sent, or certainly not received. */
  | { readonly state: 'waiting' }
  /** The server can have done it. The next run sends it with the same key. */
  | { readonly state: 'uncertain' }
  /** The server refused it for good. It holds its lane until `discard`. */
  | ({ readonly state: 'refused' } & Refusal)
  /** Nobody knows whether the server did it. Each run asks `isApplied` again. It holds its lane. */
  | { readonly state: 'unknown'; readonly cause: UnknownCause };

interface ReadableFields<Kind, Body> {
  readonly id: string;
  readonly lane: string;
  readonly kind: Kind;
  readonly body: Body;
  readonly addedAtMs: number;
}

/** A damaged request, or one that a newer version of the app stored. It holds its lane. */
export interface UnreadableRequest {
  readonly id: string;
  readonly lane: string;
  readonly state: 'unreadable';
}

export type QueuedRequest<Bodies> =
  | {
      [Kind in keyof Bodies]: ReadableFields<Kind, Bodies[Kind]> & QueuedRequestState;
    }[keyof Bodies]
  | UnreadableRequest;

/** `loading` until the storage was read. Never show it as an empty list. */
export type RequestQueueSnapshot<Bodies> =
  | { readonly status: 'loading' }
  | { readonly status: 'ready'; readonly requests: readonly QueuedRequest<Bodies>[] }
  /**
   * `damaged`: nobody can read the list, and `startOver` is the way out. `newer`: a newer version of the app
   * stored it, so advise an update. `storage`: the storage failed, and nothing is known about the list.
   */
  | {
      readonly status: 'unreadable';
      readonly reason: 'damaged' | 'newer' | 'storage';
      readonly cause: unknown;
    };

export interface SentRequest<Bodies, Kind extends keyof Bodies> {
  readonly kind: Kind;
  readonly body: Bodies[Kind];
  readonly lane?: string;
  readonly signal?: AbortSignal;
}

export type NewRequest<Bodies> = {
  [Kind in keyof Bodies]: {
    readonly kind: Kind;
    readonly body: Bodies[Kind];
    /** Requests of one lane go out one after another. All requests without a lane share one. */
    readonly lane?: string;
  };
}[keyof Bodies];

/** `request_queue_unreadable`: the stored list is damaged. `request_body_invalid`: `decode` refused the body. */
export type RequestQueueErrorCode = 'request_queue_unreadable' | 'request_body_invalid';

/** What `addAndSend` knows about its request. */
export type RequestOutcome<Result = unknown> =
  /** The server has done it. `result` is missing when `isApplied` or another tab said so. */
  | { readonly name: 'sent'; readonly id: string; readonly result: Result | undefined }
  /** The server refused it. `error` is what `send` rejected with. The request holds its lane until `discard`. */
  | { readonly name: 'refused'; readonly id: string; readonly error: unknown }
  /** Nobody knows that the server has done it. The snapshot shows the request while it is stored. */
  | { readonly name: 'kept'; readonly id: string };

type ResultsOf<Bodies> = Readonly<Record<keyof Bodies, unknown>>;

export interface RequestQueueOptions<
  Bodies,
  Results extends ResultsOf<Bodies> = ResultsOf<Bodies>,
> {
  /** The open store of the partition. The queue doesn't close it. */
  readonly storage: RequestStorage;
  /** Names the lock and the channel between tabs. Use the store name of the partition. */
  readonly partition: string;
  /** The owner of the partition. No request goes out for anybody else. */
  readonly account: ExpectedAccount;
  /** The function that the API runtime gets as `sessionSubject`. */
  readonly currentSubject: () => string | undefined;
  readonly kinds: { readonly [Kind in keyof Bodies]: RequestKind<Bodies[Kind], Results[Kind]> };
  /**
   * How long a request goes out again with its key, counted from its first attempt. It must end before the
   * server's `forget_at`, less one minute and the slowest request. The time before the first attempt doesn't count.
   */
  readonly repeatForMs: number;
  /** Time limit for one `send` or `isApplied`. Defaults to 60 seconds. */
  readonly sendTimeoutMs?: number;
  /** For example `isOffline` of `trackNetworkConnectivity`. While it is true a run sends nothing. */
  readonly isOffline?: () => boolean;
  /** Defaults to `crypto.randomUUID`. React Native lacks it: pass `randomUUID` from `expo-crypto`. */
  readonly keyFactory?: () => string;
  /** Epoch milliseconds. Defaults to `Date.now`. */
  readonly now?: () => number;
  /** Gets the failures of `onSent`. Without it they go to the client of `reportIgnoredFailures`. */
  readonly reportError?: (error: unknown) => void;
}

export interface RemoveOptions {
  /** Also removes every request behind it in its lane, in the same transaction. */
  readonly lane?: boolean;
}

/** Keeps requests on the device and sends each of them once in effect. */
export interface RequestQueue<Bodies, Results extends ResultsOf<Bodies> = ResultsOf<Bodies>> {
  /**
   * Stores a request and resolves to its ID. Call `trigger` and then `requestFollowUp` of the
   * scheduler after it. Rejects with the `StorageError` `storage_quota_exceeded` when the storage is full, and
   * then nothing is stored.
   */
  add(request: NewRequest<Bodies>): Promise<string>;
  /**
   * Stores a request as `add` does and tries it once, after those ahead of it in its lane. It rejects only
   * where `add` does. It waits 10 seconds for another tab that sends, or up to 20 when a run of this queue
   * ended meanwhile. `signal` ends the wait with `kept`, and a send that already left goes on. After `kept`
   * wake the scheduler as after `add`.
   *
   * This queue calls `onSent` before it resolves with `sent`, and does not wait for it. When another tab sent
   * the request, `onSent` ran in that tab. `sent` then comes without a result, before or after that call.
   */
  addAndSend<Kind extends keyof Bodies>(
    request: SentRequest<Bodies, Kind>,
  ): Promise<RequestOutcome<Results[Kind]>>;
  /** The list, oldest first. The same object until something changes. */
  getSnapshot(): RequestQueueSnapshot<Bodies>;
  subscribe(listener: () => void): () => void;
  /** Removes a `waiting` request. Resolves to false and removes nothing when the server can have it. */
  withdraw(id: string, options?: RemoveOptions): Promise<boolean>;
  /** Removes a `refused`, `unknown` or `unreadable` request. Resolves to false for any other. */
  discard(id: string, options?: RemoveOptions): Promise<boolean>;
  /**
   * Deletes a damaged list with all its requests, so that the queue works again. The unsent requests are
   * lost, so ask the person first. Resolves to false and changes nothing when the list is readable or newer.
   */
  startOver(): Promise<boolean>;
  /**
   * Sends what is there, one request at a time and in one tab at a time. Give it to `SyncScheduler`, whose
   * retry policy knows the errors it rejects with. Refused and unknown requests are no errors.
   */
  run(signal?: AbortSignal): Promise<void>;
  /** Ends the run. Close the queue before its storage. */
  close(): Promise<void>;
}
