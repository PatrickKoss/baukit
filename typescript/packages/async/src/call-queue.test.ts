import { describe, expect, it } from 'vitest';

import { createCallQueue } from './index.js';

describe('createCallQueue', () => {
  it('starts a call only after the earlier one has settled', async () => {
    const enqueue = createCallQueue();
    const log: string[] = [];
    let finishFirst: () => void = () => undefined;
    const first = enqueue(async () => {
      log.push('first starts');
      await new Promise<void>((resolve) => {
        finishFirst = resolve;
      });
      log.push('first ends');
    });
    const second = enqueue(() => {
      log.push('second starts');
      return Promise.resolve('second');
    });
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(log).toEqual(['first starts']);

    finishFirst();
    await first;
    await expect(second).resolves.toBe('second');
    expect(log).toEqual(['first starts', 'first ends', 'second starts']);
  });

  it('hands a failure to its caller and goes on with the next call', async () => {
    const enqueue = createCallQueue();
    const failed = enqueue(() => Promise.reject(new Error('offline')));
    const next = enqueue(() => Promise.resolve('next'));

    await expect(failed).rejects.toThrow('offline');
    await expect(next).resolves.toBe('next');
  });
});
