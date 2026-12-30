import { ignoreFailure } from '@baukit/async';
import { InMemoryStore } from '@baukit/data-contracts';
import { afterEach, beforeEach, describe, expect, it, vi, type Mock } from 'vitest';

import { SyncNetworkError } from './error.js';
import { note, open, type NoteQueue } from './test-support/note-queue.js';

const TURN_WAIT_MS = 10_000;

function heldSend() {
  let answer: (result: string) => void = () => undefined;
  const send = vi.fn(
    () =>
      new Promise<string>((resolve) => {
        answer = resolve;
      }),
  );
  return {
    send,
    answer: () => {
      answer('done');
    },
  };
}

/** A run of `queue` that waits for the answer to its first request. */
async function startRun(queue: NoteQueue, send: Mock): Promise<void> {
  await queue.add(note);
  void ignoreFailure(queue.run(), 'The test closes the queue during the run.');
  await vi.waitFor(() => {
    expect(send).toHaveBeenCalledOnce();
  });
}

describe('addAndSend while a run is active', () => {
  beforeEach(() => {
    vi.useFakeTimers();
  });
  afterEach(() => {
    vi.useRealTimers();
  });

  it('gives up after 10 seconds behind another queue, and the request stays', async () => {
    const [partition, storage] = [crypto.randomUUID(), new InMemoryStore()];
    const holder = heldSend();
    const other = open({ send: holder.send }, { partition, storage });
    await startRun(other.queue, holder.send);
    const send = vi.fn(() => Promise.resolve());
    const { queue, states } = open({ send }, { partition, storage });
    const outcome = vi.fn();
    void queue.addAndSend(note).then(outcome);

    await vi.advanceTimersByTimeAsync(TURN_WAIT_MS - 1);
    expect(outcome).not.toHaveBeenCalled();
    await vi.advanceTimersByTimeAsync(1);

    expect(outcome).toHaveBeenCalledWith({ name: 'kept', id: expect.any(String) as string });
    expect(states()).toEqual(['uncertain', 'waiting']);
    expect(send).not.toHaveBeenCalled();
    await other.queue.close();
  });

  it('waits longer for the true outcome behind a run of its own queue', async () => {
    const held = heldSend();
    const { queue } = open({ send: held.send });
    await startRun(queue, held.send);
    const outcome = queue.addAndSend(note);

    await vi.advanceTimersByTimeAsync(3 * TURN_WAIT_MS);
    held.answer();
    await vi.waitFor(() => {
      expect(held.send).toHaveBeenCalledTimes(2);
    });
    held.answer();

    await expect(outcome).resolves.toMatchObject({ name: 'sent', result: 'done' });
  });

  it('answers with kept when the queue closes', async () => {
    const held = heldSend();
    const { queue } = open({ send: held.send });
    const outcome = queue.addAndSend(note);
    await vi.waitFor(() => {
      expect(held.send).toHaveBeenCalledOnce();
    });

    await queue.close();

    await expect(outcome).resolves.toMatchObject({ name: 'kept' });
  });
});

describe('addAndSend when another queue takes the request', () => {
  /** Another queue waits for its first answer while this one stores a request behind it. */
  async function behindAnother(second: () => Promise<void>, reads: () => Promise<void>) {
    const [partition, storage] = [crypto.randomUUID(), new InMemoryStore()];
    const held = heldSend();
    const send = vi
      .fn<() => Promise<unknown>>()
      .mockImplementationOnce(held.send)
      .mockImplementationOnce(second);
    const other = open({ send }, { partition, storage });
    await startRun(other.queue, send);
    let transactions = 0;
    const own = open(
      { send },
      {
        partition,
        storage: {
          withTransaction: async (operation) => {
            transactions += 1;
            if (transactions > 2) await reads();
            return storage.withTransaction(operation);
          },
        },
      },
    );
    await vi.waitFor(() => {
      expect(own.states()).toHaveLength(1);
    });
    const outcome = own.queue.addAndSend(note);
    await vi.waitFor(() => {
      expect(other.states()).toHaveLength(2);
    });
    held.answer();
    return { send, outcome, other };
  }

  it('does not try it again after the other queue got no answer', async () => {
    const { send, outcome } = await behindAnother(
      () => Promise.reject(new SyncNetworkError('The connection was lost.')),
      () => Promise.resolve(),
    );

    await expect(outcome).resolves.toMatchObject({ name: 'kept' });
    expect(send).toHaveBeenCalledTimes(2);
  });

  it('hears that the other queue sent it while this one still reads its list', async () => {
    let read: () => void = () => undefined;
    const reading = new Promise<void>((resolve) => {
      read = resolve;
    });
    const { outcome, other } = await behindAnother(
      () => Promise.resolve(),
      () => reading,
    );
    await vi.waitFor(() => {
      expect(other.states()).toEqual([]);
    });
    await new Promise((resolve) => setTimeout(resolve, 20));
    read();

    expect(await outcome).toEqual({
      name: 'sent',
      id: expect.any(String) as string,
      result: undefined,
    });
  });
});

describe('onSent and the outcome of addAndSend', () => {
  it('calls onSent before the outcome arrives', async () => {
    const calls: string[] = [];
    const { queue } = open({
      onSent: () => {
        calls.push('onSent');
      },
    });

    await queue.addAndSend(note).then(({ name }) => calls.push(name));

    expect(calls).toEqual(['onSent', 'sent']);
  });

  it('does not wait for an onSent that never ends', async () => {
    const onSent = vi.fn(() => new Promise<void>(() => undefined));
    const { queue } = open({ onSent });

    await expect(queue.addAndSend(note)).resolves.toMatchObject({ name: 'sent' });
    expect(onSent).toHaveBeenCalledOnce();
  });

  const failure = new Error('The view is gone.');
  it.each([
    [
      'throws',
      () => {
        throw failure;
      },
    ],
    ['rejects', () => Promise.reject(failure)],
  ])(
    'tells reportError about an onSent that %s, and the outcome stays sent',
    async (_how, onSent) => {
      const reportError = vi.fn();
      const { queue } = open({ onSent }, { reportError });

      await expect(queue.addAndSend(note)).resolves.toMatchObject({ name: 'sent' });
      await vi.waitFor(() => {
        expect(reportError).toHaveBeenCalledExactlyOnceWith(failure);
      });
    },
  );
});
