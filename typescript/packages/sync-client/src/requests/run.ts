import { requestsSent, type ExpectedAccount } from '@baukit/api-runtime';
import { withTimeLimit } from '@baukit/async';

import {
  SyncAuthError,
  SyncLocalApplyError,
  SyncNetworkError,
  SyncTransportError,
} from '../error.js';
import { abortedRun, requireRunning } from './aborted.js';
import type { Refusal, SendContext, StoredRequest, UnknownCause } from './contracts.js';
import { ACCOUNT, soonest, readFailure, type Failure } from './failure.js';
import type { Outcomes } from './outcomes.js';
import { ageOf, type AskStep, type ReadableRequest } from './list.js';
import type { RequestList, SendStep, Step } from './list.js';
import type { RequestPosition, StoredState } from './stored.js';

export interface SenderOptions {
  readonly list: RequestList;
  readonly account: ExpectedAccount;
  readonly currentSubject: () => string | undefined;
  readonly isOffline: () => boolean;
  readonly keyFactory: () => string;
  readonly now: () => number;
  readonly sendTimeoutMs: number;
  /** Shows the new list here and in the other tabs. They also learn which request the server has done. */
  readonly changed: (sentId?: string) => Promise<void>;
  readonly outcomes: Outcomes;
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
  | { readonly failure: Failure; readonly error: unknown; readonly sent: number | undefined };

/** Works through the list. Call `run` only while holding the lock of the partition. */
export class RequestSender {
  /** Whether this queue has the turn. */
  isActive = false;
  private lastLane: string | undefined;

  constructor(private readonly options: SenderOptions) {}

  run(signal: AbortSignal): Promise<void> {
    return this.whileActive(() => this.runAll(signal));
  }

  /**
   * Works through one lane until the outcome of a request is known. The caller hears of failures through
   * the outcome only, and the next `run` finds them again.
   */
  runTo(position: RequestPosition, signal: AbortSignal): Promise<void> {
    return this.whileActive(() => this.runLaneTo(position, signal));
  }

  private async whileActive(work: () => Promise<void>): Promise<void> {
    this.isActive = true;
    try {
      await work();
    } finally {
      this.isActive = false;
    }
  }

  private async runAll(signal: AbortSignal): Promise<void> {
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

  private async runLaneTo(position: RequestPosition, signal: AbortSignal): Promise<void> {
    const run: Run = { signal, renewed: new Set() };
    while (this.options.outcomes.isExpected(position.id)) {
      requireRunning(signal);
      const step = await stored(this.options.list.nextStepTo(position, () => this.reasonToStop()));
      if (step === undefined || step.action === 'stop') return;
      if ((await this.perform(step, run)) !== 'next') return;
    }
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
    try {
      if (step.action === 'ask') return await this.ask(step, run);
      if (!step.isRepeat) await this.options.changed();
      return await this.send(step, run);
    } finally {
      this.options.outcomes.settle({ name: 'kept', id: step.request.id });
    }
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
        call.error,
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
    return this.refuse(request, answer, call.error);
  }

  private async ask(
    { request, attempt, cause, ageMs }: AskStep,
    run: Run,
    sendError?: unknown,
  ): Promise<Outcome> {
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
    return this.refuse(request, refusal, sendError);
  }

  private async refuse(
    request: ReadableRequest,
    refusal: Refusal,
    error: unknown,
  ): Promise<Outcome> {
    const { id } = request;
    const isKept = await this.keep(request, { name: 'refused', refusal });
    if (isKept) this.options.outcomes.settle({ name: 'refused', id, error });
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
    await this.options.changed(isRemoved ? request.id : undefined);
    this.options.outcomes.settle({ name: 'sent', id: request.id, result });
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

  private async keep(request: ReadableRequest, state: StoredState, key?: string): Promise<boolean> {
    const isKept = await stored(
      this.options.list.settle(request, key === undefined ? { state } : { state, key }),
    );
    await this.options.changed();
    return isKept;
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
      return { failure, error, sent: isLate ? undefined : requestsSent(error) };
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
