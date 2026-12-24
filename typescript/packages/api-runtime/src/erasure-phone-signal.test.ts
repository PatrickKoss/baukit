import {
  AbortController as PhoneAbortController,
  AbortSignal as PhoneAbortSignal,
} from 'abort-controller';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { createProfileErasureClient } from './erasure.js';
import { NetworkError, type FetchImplementation } from './index.js';

const operationId = 'c6417b1e-4092-4ab8-8dce-e16222c160f3';
const completedAt = '2026-10-03T12:00:00Z';
const pending = { status: 'pending', operationId };
const completed = { status: 'completed', operationId, completedAt };

/** The answers of the server in order. The fetch of a phone rejects an aborted request by itself. */
function phone(...answers: readonly object[]) {
  const queue = [...answers];
  const fetch = vi.fn<FetchImplementation>((_input, init) => {
    if (init?.signal?.aborted === true) {
      return Promise.reject(new Error('The operation was aborted.'));
    }
    return Promise.resolve(Response.json(queue.shift()));
  });
  const client = createProfileErasureClient({
    fetch,
    account: 'subject-a',
    storage: { get: () => null, set: () => undefined, delete: () => undefined },
    keyFactory: () => 'b7e64cbd-4521-4515-b4c7-3ffb1c7a72b7',
  });
  return { client, fetch };
}

async function rejection(promise: Promise<unknown>): Promise<unknown> {
  try {
    await promise;
  } catch (cause) {
    return cause;
  }
  throw new Error('the call was expected to fail');
}

describe.each([
  ['the web', AbortController, AbortSignal],
  ['a phone', PhoneAbortController, PhoneAbortSignal],
])('erasure with a signal of %s', (_name, controllerType, signalType) => {
  beforeEach(() => {
    vi.stubGlobal('AbortController', controllerType);
    vi.stubGlobal('AbortSignal', signalType);
  });

  afterEach(() => {
    vi.useRealTimers();
    vi.unstubAllGlobals();
  });

  it('reads the status', async () => {
    const { client, fetch } = phone(completed);
    const { signal } = new AbortController();

    await expect(client.poll(operationId, { signal })).resolves.toEqual(completed);

    expect(fetch).toHaveBeenCalledTimes(1);
  });

  it('waits for the next read', async () => {
    vi.useFakeTimers();
    const { client, fetch } = phone(pending, completed);
    const { signal } = new AbortController();
    const polling = client.poll(operationId, { signal });
    await vi.runAllTimersAsync();

    await expect(polling).resolves.toEqual(completed);
    expect(fetch).toHaveBeenCalledTimes(2);
  });

  it('sends no status read after an abort', async () => {
    const { client, fetch } = phone(completed);
    const controller = new AbortController();
    controller.abort();

    const cause = await rejection(client.poll(operationId, { signal: controller.signal }));

    expect(cause).toBeInstanceOf(NetworkError);
    expect(cause).toMatchObject({ aborted: true });
    expect(fetch).not.toHaveBeenCalled();
  });

  it('stops waiting on an abort', async () => {
    vi.useFakeTimers();
    const { client, fetch } = phone(pending, completed);
    const controller = new AbortController();
    const polling = rejection(client.poll(operationId, { signal: controller.signal }));
    await vi.advanceTimersByTimeAsync(0);
    controller.abort();

    const cause = await polling;

    expect(cause).toBeInstanceOf(NetworkError);
    expect(cause).toMatchObject({ aborted: true });
    expect(fetch).toHaveBeenCalledTimes(1);
    expect(vi.getTimerCount()).toBe(0);
  });

  it('reports an abort during a status read as one', async () => {
    const { client, fetch } = phone();
    const controller = new AbortController();
    fetch.mockImplementationOnce(() => {
      controller.abort();
      return Promise.reject(new Error('The operation was aborted.'));
    });

    const cause = await rejection(client.poll(operationId, { signal: controller.signal }));

    expect(cause).toBeInstanceOf(NetworkError);
    expect(cause).toMatchObject({ aborted: true });
  });

  it('erases with a signal', async () => {
    const { client, fetch } = phone(completed);
    const { signal } = new AbortController();

    await expect(client.erase(signal)).resolves.toEqual(completed);

    expect(fetch).toHaveBeenCalledTimes(1);
  });

  it('does not call an erasure ambiguous that was aborted before it was sent', async () => {
    const { client, fetch } = phone(completed);
    const controller = new AbortController();
    controller.abort();

    const cause = await rejection(client.erase(controller.signal));

    expect(cause).toBeInstanceOf(NetworkError);
    expect(cause).toMatchObject({ aborted: true });
    expect(fetch).not.toHaveBeenCalled();
  });
});
