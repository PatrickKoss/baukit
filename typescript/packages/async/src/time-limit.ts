/**
 * Settles as `work` does, or rejects after `milliseconds`. The work goes on, and its late result is dropped.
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
      reject(new Error(`The work did not finish in ${String(milliseconds)} ms.`));
      onLimit?.();
    }, milliseconds);
  });
  try {
    return await Promise.race([work, limit]);
  } finally {
    clearTimeout(timer);
  }
}
