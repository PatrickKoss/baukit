import { createCallQueue, type CallQueue } from '@baukit/async';

interface WebLocks {
  request<T>(name: string, work: () => Promise<T>): Promise<T>;
}

interface SlotQueue {
  readonly run: CallQueue;
  waiting: number;
}

const LOCK_PREFIX = 'baukit-idempotency:';
const queues = new Map<string, SlotQueue>();

/** Runs work on one slot in call order, one at a time across all tabs of an origin. */
export async function takeSlotTurn<T>(slot: string, work: () => Promise<T>): Promise<T> {
  const queue = queues.get(slot) ?? { run: createCallQueue(), waiting: 0 };
  queues.set(slot, queue);
  queue.waiting += 1;
  try {
    return await queue.run(() => underWebLock(slot, work));
  } finally {
    queue.waiting -= 1;
    if (queue.waiting === 0) queues.delete(slot);
  }
}

function underWebLock<T>(slot: string, work: () => Promise<T>): Promise<T> {
  const { navigator } = globalThis as { navigator?: { locks?: WebLocks } };
  return navigator?.locks === undefined
    ? work()
    : navigator.locks.request(`${LOCK_PREFIX}${slot}`, work);
}
