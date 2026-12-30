import type { RequestOutcome } from './contracts.js';
import type { Outcomes } from './outcomes.js';
import type { RequestSender } from './run.js';
import type { RequestPosition } from './stored.js';
import type { QueueTurns } from './turns.js';

const TURN_WAIT_MS = 10_000;

export interface DeliveryParts {
  readonly turns: QueueTurns;
  readonly sender: RequestSender;
  readonly outcomes: Outcomes;
}

/**
 * Stores a request and tries it once. An active run of this queue can take it first, and then its outcome
 * counts and nothing is sent here.
 */
export async function deliver(
  { turns, sender, outcomes }: DeliveryParts,
  position: RequestPosition,
  store: () => Promise<void>,
  signal: AbortSignal | undefined,
): Promise<RequestOutcome> {
  const { id } = position;
  const giveUp = () => {
    outcomes.settle({ name: 'kept', id });
  };
  const outcome = outcomes.expect(id);
  try {
    await store();
  } catch (error) {
    giveUp();
    throw error;
  }
  const waiting = new AbortController();
  const timer = setInterval(() => {
    if (!sender.isActive) giveUp();
  }, TURN_WAIT_MS);
  signal?.addEventListener('abort', giveUp);
  if (signal?.aborted === true) giveUp();
  const work = (stopping: AbortSignal) => sender.runTo(position, stopping);
  void turns.take(work, { wait: waiting.signal }).then(giveUp, giveUp);
  try {
    return await outcome;
  } finally {
    waiting.abort();
    clearInterval(timer);
    signal?.removeEventListener('abort', giveUp);
  }
}
