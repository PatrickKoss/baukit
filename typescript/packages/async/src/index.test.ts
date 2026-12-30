import { afterEach, describe, expect, it, vi } from 'vitest';
import {
  createStuckWorkWatch,
  ignoreFailure,
  reportIgnoredFailures,
  retryableOnce,
  runInBackground,
  TimeLimitError,
  withTimeLimit,
  type IgnoredFailureClient,
} from './index.js';

const failure = new Error('offline');

async function flush(): Promise<void> {
  await new Promise((resolve) => setTimeout(resolve, 0));
}

describe('runInBackground', () => {
  it('hands a rejection to the handler', async () => {
    const onError = vi.fn();
    runInBackground(Promise.reject(failure), onError);
    await flush();
    expect(onError).toHaveBeenCalledExactlyOnceWith(failure);
  });

  it('also reports an error thrown in a chained handler', async () => {
    const onError = vi.fn();
    const chained = Promise.resolve().then(() => {
      throw failure;
    });
    runInBackground(chained, onError);
    await flush();
    expect(onError).toHaveBeenCalledExactlyOnceWith(failure);
  });
});

describe('ignoreFailure', () => {
  let stop: (() => void) | undefined;

  afterEach(() => {
    stop?.();
    stop = undefined;
  });

  function client(level: string): IgnoredFailureClient {
    return { level: () => level, captureError: vi.fn(() => Promise.resolve()) };
  }

  it('keeps the value and turns a rejection into undefined', async () => {
    await expect(ignoreFailure(Promise.resolve(1), 'cache is optional')).resolves.toBe(1);
    await expect(
      ignoreFailure(Promise.reject(failure), 'cache is optional'),
    ).resolves.toBeUndefined();
  });

  it('reports the error and the reason only at debug level', async () => {
    const debug = client('debug');
    stop = reportIgnoredFailures(debug);
    await ignoreFailure(Promise.reject(failure), 'cache is optional');
    expect(debug.captureError).toHaveBeenCalledExactlyOnceWith(failure, {
      componentName: 'cache is optional',
    });

    const quiet = client('error');
    stop = reportIgnoredFailures(quiet);
    await ignoreFailure(Promise.reject(failure), 'cache is optional');
    expect(quiet.captureError).not.toHaveBeenCalled();
  });

  it('resolves even when the report fails', async () => {
    stop = reportIgnoredFailures({
      level: () => 'debug',
      captureError: () => Promise.reject(new Error('relay down')),
    });
    await expect(ignoreFailure(Promise.reject(failure), 'x')).resolves.toBeUndefined();
    await flush();
  });

  it('keeps a newer client when an older one stops', async () => {
    const stopOld = reportIgnoredFailures(client('debug'));
    const newer = client('debug');
    stop = reportIgnoredFailures(newer);
    stopOld();
    await ignoreFailure(Promise.reject(failure), 'x');
    expect(newer.captureError).toHaveBeenCalledOnce();
  });
});

describe('retryableOnce', () => {
  it('shares one load between callers and keeps its result', async () => {
    const load = vi.fn(() => Promise.resolve('sdk'));
    const once = retryableOnce(load);
    await expect(Promise.all([once(), once()])).resolves.toEqual(['sdk', 'sdk']);
    await once();
    expect(load).toHaveBeenCalledOnce();
  });

  it('tries again after a failed load, even from the first catch handler', async () => {
    const load = vi
      .fn<() => Promise<string>>()
      .mockRejectedValueOnce(failure)
      .mockResolvedValue('sdk');
    const once = retryableOnce(load);
    await expect(once().catch(() => once())).resolves.toBe('sdk');
    expect(load).toHaveBeenCalledTimes(2);
  });

  it('keeps the new load when one from before a reset fails late', async () => {
    const before = Promise.withResolvers<string>();
    const load = vi
      .fn<() => Promise<string>>()
      .mockReturnValueOnce(before.promise)
      .mockResolvedValue('new');
    const once = retryableOnce(load);
    const stale = once();
    once.reset();
    await expect(once()).resolves.toBe('new');
    before.reject(failure);
    await expect(stale).rejects.toBe(failure);
    await expect(once()).resolves.toBe('new');
    expect(load).toHaveBeenCalledTimes(2);
  });
});

describe('createStuckWorkWatch', () => {
  it('has one limit for all calls that join the running work', async () => {
    vi.useFakeTimers();
    try {
      const never = new Promise<never>(() => undefined);
      const onStuck = vi.fn();
      const watch = createStuckWorkWatch(1000);
      watch(Promise.reject(failure), onStuck);
      await vi.advanceTimersByTimeAsync(0);
      watch(never, onStuck);
      await vi.advanceTimersByTimeAsync(900);
      watch(never, onStuck);
      expect(onStuck).not.toHaveBeenCalled();
      await vi.advanceTimersByTimeAsync(100);
      expect(onStuck).toHaveBeenCalledOnce();

      watch(never, onStuck);
      await vi.advanceTimersByTimeAsync(999);
      expect(onStuck).toHaveBeenCalledOnce();
      await vi.advanceTimersByTimeAsync(1);
      expect(onStuck).toHaveBeenCalledTimes(2);
    } finally {
      vi.useRealTimers();
    }
  });
});

describe('withTimeLimit', () => {
  it('settles as the work does', async () => {
    await expect(withTimeLimit(Promise.resolve('value'), 1000)).resolves.toBe('value');
    await expect(withTimeLimit(Promise.reject(failure), 1000)).rejects.toBe(failure);
  });

  it('rejects once the time passed and drops a late failure', async () => {
    vi.useFakeTimers();
    try {
      const work = new Promise<void>((_resolve, reject) => {
        setTimeout(() => {
          reject(failure);
        }, 2000);
      });
      const onLimit = vi.fn();
      const limited = expect(withTimeLimit(work, 1000, onLimit)).rejects.toBeInstanceOf(
        TimeLimitError,
      );
      await expect(withTimeLimit(Promise.resolve('value'), 1000, onLimit)).resolves.toBe('value');
      expect(onLimit).not.toHaveBeenCalled();
      await vi.advanceTimersByTimeAsync(1000);
      await limited;
      await vi.advanceTimersByTimeAsync(1000);
      expect(onLimit).toHaveBeenCalledOnce();
      expect(vi.getTimerCount()).toBe(0);
    } finally {
      vi.useRealTimers();
    }
  });
});
