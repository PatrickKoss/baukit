import { ignoreFailure } from '@baukit/async';
import type { JsonValue } from '@baukit/data-contracts';
import { CodedError } from '@baukit/type-guards';

import type {
  NewRequest,
  RequestQueue,
  RequestQueueErrorCode,
  RequestQueueOptions,
} from './contracts.js';
import { decodeBody, RequestList, type AnyKind } from './list.js';
import { openChangeNotice } from './notice.js';
import { RequestSender } from './run.js';
import { QueueTurns } from './turns.js';
import { QueueView } from './view.js';

const DEFAULT_SEND_TIMEOUT_MS = 60_000;
const DEFAULT_LANE = '';

/**
 * Opens the queue of one account partition. Rows that sync with a cursor belong into the outbox of the
 * sync engine, not here.
 */
export function createRequestQueue<Bodies extends object>(
  options: RequestQueueOptions<Bodies>,
): RequestQueue<Bodies> {
  const kinds = new Map<string, AnyKind>(Object.entries<AnyKind>(options.kinds));
  const {
    now = Date.now,
    keyFactory = randomKey,
    sendTimeoutMs = DEFAULT_SEND_TIMEOUT_MS,
  } = options;
  const { repeatForMs, partition } = options;
  requirePositive({ repeatForMs, sendTimeoutMs });
  const name = `baukit.requests:${partition}`;
  const list = new RequestList({ storage: options.storage, kinds, repeatForMs, now, keyFactory });
  const turns = new QueueTurns(name);
  const view = new QueueView<Bodies>(() => list.requests());
  const notice = openChangeNotice(name, () => {
    view.refreshInBackground();
  });
  const changed = () => {
    if (!turns.isClosed) notice.send();
    return view.refresh();
  };
  const sender = new RequestSender({
    list,
    keyFactory,
    now,
    sendTimeoutMs,
    changed,
    account: options.account,
    currentSubject: options.currentSubject,
    isOffline: options.isOffline ?? (() => false),
    reportError: options.reportError ?? reportIgnored,
  });
  const removeIf = async (removal: () => Promise<boolean>) => {
    turns.requireOpen();
    const isRemoved = await removal();
    if (isRemoved) await changed();
    return isRemoved;
  };

  view.refreshInBackground();
  return {
    add: async ({ kind, body, lane = DEFAULT_LANE }: NewRequest<Bodies>) => {
      turns.requireOpen();
      const request = readable(kinds, String(kind), body);
      const id = keyFactory();
      await list.add({ id, lane }, { ...request, key: keyFactory() });
      await changed();
      return id;
    },
    getSnapshot: () => view.snapshot,
    subscribe: (listener) => view.subscribe(listener),
    withdraw: (id, removal = {}) => removeIf(() => list.withdraw(id, removal)),
    discard: (id, removal = {}) => removeIf(() => list.discard(id, removal)),
    startOver: async () => {
      const hasStartedOver = await turns.take(() => list.startOver());
      if (hasStartedOver) await changed();
      return hasStartedOver;
    },
    run: (signal) => turns.take((stopping) => sender.run(stopping), signal),
    close: async () => {
      if (turns.isClosed) return;
      const closed = turns.close();
      view.close();
      notice.close();
      await closed;
      await view.refresh();
    },
  };
}

/** The new request, if this app can read it again later. */
function readable(kinds: ReadonlyMap<string, AnyKind>, name: string, body: unknown) {
  const kind = kinds.get(name);
  const json = asJson(body);
  if (kind === undefined || json === undefined) throw invalidBody();
  if (decodeBody(kind, json, kind.version) === undefined) throw invalidBody();
  return { kind: name, version: kind.version, body: json };
}

function invalidBody(): CodedError<RequestQueueErrorCode> {
  return new CodedError<RequestQueueErrorCode>('request_body_invalid');
}

/** The body as the storage gives it back. */
function asJson(body: unknown): JsonValue | undefined {
  const text = JSON.stringify(body) as string | undefined;
  return text === undefined ? undefined : (JSON.parse(text) as JsonValue);
}

function reportIgnored(error: unknown): void {
  void ignoreFailure(Promise.reject(asError(error)), 'The request is done without onSent.');
}

function asError(error: unknown): Error {
  return error instanceof Error ? error : new Error('onSent failed.', { cause: error });
}

function requirePositive(times: Readonly<Record<string, number>>): void {
  for (const [option, value] of Object.entries(times)) {
    if (!Number.isFinite(value) || value <= 0) throw new RangeError(`${option} must be positive`);
  }
}

function randomKey(): string {
  const runtime: { readonly crypto?: Partial<Crypto> } = globalThis;
  if (runtime.crypto?.randomUUID === undefined) {
    throw new Error(
      'crypto.randomUUID is missing. Pass keyFactory, for example randomUUID from expo-crypto.',
    );
  }
  return runtime.crypto.randomUUID();
}
