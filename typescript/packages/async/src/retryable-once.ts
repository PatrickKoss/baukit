export interface RetryableOnce<T> {
  /** Returns the shared load, and starts it when none is running or done. */
  (): Promise<T>;
  /** Forgets the current load, so the next call starts a new one. */
  reset(): void;
}

/** Shares one load between callers. A failed load is forgotten, so the next call tries again. */
export function retryableOnce<T>(load: () => Promise<T>): RetryableOnce<T> {
  let current: Promise<T> | undefined;

  const start = (): Promise<T> => {
    const attempt = load();
    current = attempt;
    attempt.catch(() => {
      if (current === attempt) current = undefined;
    });
    return attempt;
  };

  return Object.assign(() => current ?? start(), {
    reset: () => {
      current = undefined;
    },
  });
}
