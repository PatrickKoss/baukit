import { abortedRun, requireRunning } from './aborted.js';

const waitingTurns = new Map<string, Promise<void>>();

/** Runs `work` while no other tab and no other queue of this process works on `name`. */
export async function takeTurn<Result>(
  name: string,
  signal: AbortSignal,
  work: () => Promise<Result>,
): Promise<Result> {
  requireRunning(signal);
  const runtime: { readonly navigator?: { readonly locks?: LockManager } } = globalThis;
  const locks = runtime.navigator?.locks;
  if (locks === undefined) return takeLocalTurn(name, signal, work);
  const turn = { isMine: false };
  try {
    return await locks.request(name, { signal }, () => {
      turn.isMine = true;
      return work();
    });
  } catch (error) {
    if (!turn.isMine) requireRunning(signal);
    throw error;
  }
}

async function takeLocalTurn<Result>(
  name: string,
  signal: AbortSignal,
  work: () => Promise<Result>,
): Promise<Result> {
  const before = waitingTurns.get(name) ?? Promise.resolve();
  let end: () => void = () => undefined;
  const mine = new Promise<void>((resolve) => {
    end = resolve;
  });
  const both = before.then(() => mine);
  waitingTurns.set(name, both);
  try {
    await untilAborted(before, signal);
    return await work();
  } finally {
    end();
    if (waitingTurns.get(name) === both) waitingTurns.delete(name);
  }
}

async function untilAborted(turn: Promise<void>, signal: AbortSignal): Promise<void> {
  let stop: () => void = () => undefined;
  const aborted = new Promise<never>((_resolve, reject) => {
    stop = () => {
      reject(abortedRun());
    };
  });
  signal.addEventListener('abort', stop);
  try {
    await Promise.race([turn, aborted]);
  } finally {
    signal.removeEventListener('abort', stop);
  }
}
