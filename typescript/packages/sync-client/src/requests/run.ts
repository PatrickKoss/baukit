import { requestsSent, type ExpectedAccount } from '@baukit/api-runtime';
import { withTimeLimit } from '@baukit/async';

import {
  SyncAuthError,
  SyncLocalApplyError,
  SyncNetworkError,
  SyncTransportError,
} from '../error.js';
import { abortedRun, requireRunning } from './aborted.js';
import type { SendContext, StoredRequest, UnknownCause } from './contracts.js';
import { ACCOUNT, soonest, readFailure, type Failure } from './failure.js';
import { ageOf, type AskStep, type ReadableRequest } from './list.js';
import type { RequestList, SendStep, Step } from './list.js';
import type { StoredState } from './stored.js';

export interface SenderOptions {
  readonly list: RequestList;
  readonly account: ExpectedAccount;
  readonly currentSubject: () => string | undefined;
  readonly isOffline: () => boolean;
  readonly keyFactory: () => string;
  readonly now: () => number;
  readonly sendTimeoutMs: number;
  /** Shows the new list here and in the other tabs. */
  readonly changed: () => Promise<void>;
  readonly reportError: (error: unknown) => void;
}

interface Run {
  readonly signal: AbortSignal;
  /** The requests that got a new key in this run. */
  readonly renewed: Set<string>;
}

/** What a step means for the rest of the run. */
type Outcome = 'next' | { readonly ends: 'lane' | 'run'; readonly error?: SyncTransportError };

type Call<Result> =
  | { readonly failure?: undefined; readonly result: Result }
  | { readonly failure: Failure; readonly sent: number | undefined };

/** Works through the list. Call `run` only while holding the lock of the partition. */
export class RequestSender {
  private lastLane: string | undefined;

  constructor(private readonly options: SenderOptions) {}

  async run(signal: AbortSignal): Promise<void> {
    const endedLanes = new Set<string>();
    const run: Run = { signal, renewed: new Set() };
    let failure: SyncTransportError | undefined;
    for (;;) {
      if (signal.aborted) throw abortedRun();
      const step = await stored(
        this.options.list.nextStep({ endedLanes, lastLane: this.lastLane }, () =>
          this.reasonToStop(),
        ),
      );
      if (step === undefined) break;
      if (step.action === 'stop') throw step.error;
      const outcome = await this.perform(step, run);
      if (outcome === 'next') continue;
      const { lane } = step.request;
      endedLanes.add(lane);
      if (outcome.error === undefined) continue;
      if (outcome.ends === 'run') {
        this.lastLane = lane;
        throw outcome.error;
      }
      failure = soonest(failure, outcome.error);
    }
    this.lastLane = undefined;
    if (failure !== undefined) throw failure;
  }

  private reasonToStop(): SyncTransportError | undefined {
    if (!this.isOwner()) return new SyncAuthError(ACCOUNT);
    if (this.options.isOffline()) return new SyncNetworkError('The device is offline.');
    return undefined;
  }

  private isOwner(): boolean {
    return this.options.currentSubject() === this.options.account.subject;
  }

  private async perform(step: Step, run: Run): Promise<Outcome> {
    if (step.action === 'ask') return this.ask(step, run);
    if (!step.isRepeat) await this.options.changed();
    return this.send(step, run);
  }

  private async send({ request, attempt, isRepeat }: SendStep, run: Run): Promise<Outcome> {
    const { kind, entry } = request;
    const call = await this.call(run.signal, (context) =>
      kind.send(content(request), { ...context, key: entry.key }),
    );
    const neverLeft = call.failure !== undefined && !isRepeat && call.sent === 0;
    if (neverLeft) await this.keep(request, { name: 'waiting' });
    if (!this.isOwner()) return { ends: 'run', error: new SyncAuthError(ACCOUNT) };
    if (call.failure === undefined) return this.finish(request, call.result);
    const { answer } = call.failure;
    if (answer === 'unclear') return call.failure;
    const settle = (cause: UnknownCause) =>
      this.ask(
        { action: 'ask', request, attempt, cause, ageMs: ageOf(attempt, this.options.now()) },
        run,
      );
    if (answer === 'expired') {
      return kind.repeatable === 'by-id'
        ? this.renew(request, run, {
            name: 'uncertain',
            firstAttemptAtMs: attempt.lastAttemptAtMs,
            ...attempt,
          })
        : settle({ reason: 'too-late' });
    }
    const isOnlyAttempt = !isRepeat && call.sent === 1;
    if (!isOnlyAttempt && kind.repeatable !== 'by-id') {
      return settle({ reason: 'refused', ...answer });
    }
    await this.keep(request, { name: 'refused', refusal: answer });
    return 'next';
  }

  private async ask({ request, attempt, cause, ageMs }: AskStep, run: Run): Promise<Outcome> {
    const { kind } = request;
    const call = await this.call(run.signal, async (context) =>
      kind.isApplied?.(content(request), { ...context, lastAttemptAgeMs: ageMs }),
    );
    if (!this.isOwner()) return { ends: 'run', error: new SyncAuthError(ACCOUNT) };
    if (call.failure !== undefined) return call.failure;
    if (call.result === 'applied') return this.finish(request, undefined);
    if (call.result !== 'not-applied') {
      const { lastAttemptAtMs, clockResets } = attempt;
      await this.keep(request, { name: 'unknown', cause, lastAttemptAtMs, clockResets });
      return { ends: 'lane' };
    }
    if (cause.reason === 'too-late') return this.renew(request, run, { name: 'waiting' });
    const { status, code } = cause;
    const refusal = code === undefined ? { status } : { status, code };
    await this.keep(request, { name: 'refused', refusal });
    return 'next';
  }

  /** Stores a new key before its first use, at most once for each request in a run. */
  private async renew(request: ReadableRequest, run: Run, state: StoredState): Promise<Outcome> {
    if (run.renewed.has(request.id)) {
      const message = 'The server refused the new key of a stored request too.';
      return { ends: 'lane', error: new SyncTransportError(message, false) };
    }
    run.renewed.add(request.id);
    await this.keep(request, state, this.options.keyFactory());
    return 'next';
  }

  private async finish(request: ReadableRequest, result: unknown): Promise<Outcome> {
    const isRemoved = await stored(this.options.list.settle(request, 'done'));
    await this.options.changed();
    if (isRemoved) void this.tellApp(request, result);
    return 'next';
  }

  private async tellApp(request: ReadableRequest, result: unknown): Promise<void> {
    try {
      await request.kind.onSent?.(content(request), result);
    } catch (error) {
      this.options.reportError(error);
    }
  }

  private async keep(request: ReadableRequest, state: StoredState, key?: string): Promise<void> {
    await stored(this.options.list.settle(request, key === undefined ? { state } : { state, key }));
    await this.options.changed();
  }

  /** Ends with the time limit or the run, also when the app ignores the signal. */
  private async call<Result>(
    runSignal: AbortSignal,
    work: (context: Omit<SendContext, 'key'>) => Promise<Result>,
  ): Promise<Call<Result>> {
    const { account, sendTimeoutMs } = this.options;
    requireRunning(runSignal);
    const controller = new AbortController();
    let stop: () => void = () => undefined;
    const stopped = new Promise<never>((_resolve, reject) => {
      stop = () => {
        reject(abortedRun());
        controller.abort();
      };
    });
    runSignal.addEventListener('abort', stop);
    try {
      const running = (async () => work({ signal: controller.signal, account }))();
      const result = await withTimeLimit(Promise.race([running, stopped]), sendTimeoutMs, () => {
        controller.abort();
      });
      return { result };
    } catch (error) {
      requireRunning(runSignal);
      const isLate = controller.signal.aborted;
      const failure = isLate ? late(error) : readFailure(error);
      return { failure, sent: isLate ? undefined : requestsSent(error) };
    } finally {
      runSignal.removeEventListener('abort', stop);
    }
  }
}

function late(cause: unknown): Failure {
  const error = new SyncNetworkError('The stored request took too long.', cause);
  return { answer: 'unclear', ends: 'lane', error };
}

function content({ id, body }: ReadableRequest): StoredRequest<unknown> {
  return { id, body };
}

async function stored<Result>(change: Promise<Result>): Promise<Result> {
  try {
    return await change;
  } catch (cause) {
    throw new SyncLocalApplyError('The list of stored requests could not be updated.', cause);
  }
}
