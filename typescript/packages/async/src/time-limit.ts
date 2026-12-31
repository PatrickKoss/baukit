/** The rejection of `withTimeLimit` for work that did not settle in time. */
export class TimeLimitError extends Error {
  public constructor(milliseconds: number) {
    super(`The work did not finish in ${String(milliseconds)} ms.`);
    this.name = 'TimeLimitError';
  }
}

/**
 * Settles as `work` does, or rejects with a `TimeLimitError` after `milliseconds`. The work goes on, and its late result is dropped.
 * `onLimit` runs when the time passes, for example to end the work.
 */
export async function withTimeLimit<T>(
  work: Promise<T>,
  milliseconds: number,
  onLimit?: () => void,
): Promise<T> {
  let timer: ReturnType<typeof setTimeout> | undefined;
  const limit = new Promise<never>((_resolve, reject) => {
    timer = setTimeout(() => {
      reject(new TimeLimitError(milliseconds));
      onLimit?.();
    }, milliseconds);
  });
  try {
    return await Promise.race([work, limit]);
  } finally {
    clearTimeout(timer);
  }
}

/**
 * Watches work that an SDK shares with every later caller, such as a running request. `onStuck` runs when
 * the work of the first call has not settled after `milliseconds`. Until then, further calls join it.
 */
export type StuckWorkWatch = (work: Promise<unknown>, onStuck: () => void) => void;

export function createStuckWorkWatch(milliseconds: number): StuckWorkWatch {
  let isWatching = false;
  return (work, onStuck) => {
    if (isWatching) return;
    isWatching = true;
    const end = () => {
      isWatching = false;
    };
    withTimeLimit(work, milliseconds, onStuck).then(end, end);
  };
}
