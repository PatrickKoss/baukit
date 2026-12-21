import type { SessionLocks } from './browser-session-support.js';

export type Turn<T> = { readonly granted: true; readonly value: T } | { readonly granted: false };

/**
 * One tab at a time begins, refreshes or ends the session. The answers to these requests set or delete
 * the session cookie, so a late answer about an old session would replace or delete the cookie of a new one.
 */
export class SessionTurns {
  public constructor(
    private readonly locks: SessionLocks | undefined,
    private readonly name: string,
  ) {}

  public take<T>(work: () => Promise<T>): Promise<T> {
    return this.locks === undefined ? work() : this.locks.request(this.name, work);
  }

  /** Gives up when the turn did not begin after `milliseconds`. Work that began has no limit here. */
  public async takeWithin<T>(milliseconds: number, work: () => Promise<T>): Promise<Turn<T>> {
    let isGivenUp = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const limit = new Promise<Turn<T>>((resolve) => {
      timer = setTimeout(() => {
        isGivenUp = true;
        resolve({ granted: false });
      }, milliseconds);
    });
    const turn = this.take(async (): Promise<Turn<T>> => {
      if (isGivenUp) return { granted: false };
      clearTimeout(timer);
      return { granted: true, value: await work() };
    });
    try {
      return await Promise.race([turn, limit]);
    } finally {
      clearTimeout(timer);
    }
  }
}

/** Aborts `work` after `milliseconds`, so a request without an answer does not keep the turn. */
export async function withAbort<T>(
  milliseconds: number,
  work: (signal: AbortSignal) => Promise<T>,
): Promise<T> {
  const controller = new AbortController();
  const timer = setTimeout(() => {
    controller.abort();
  }, milliseconds);
  try {
    return await work(controller.signal);
  } finally {
    clearTimeout(timer);
  }
}
