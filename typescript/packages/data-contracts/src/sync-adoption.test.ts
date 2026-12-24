import { NetworkError } from '@baukit/api-runtime';
import {
  AbortController as PhoneAbortController,
  AbortSignal as PhoneAbortSignal,
} from 'abort-controller';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import {
  PersistenceIdentityMismatchError,
  recheckServerSubjectBeforeSyncAdoption,
} from './identity.js';

describe('fenced sync adoption', () => {
  it('refuses to adopt when the lifecycle moved during the recheck', async () => {
    const lifecycle = { transitionRevision: 1 };
    const adopt = vi.fn();
    const adoption = recheckServerSubjectBeforeSyncAdoption({
      partitionSubject: 'account-a',
      lifecycle,
      readServerSubject: () => {
        lifecycle.transitionRevision = 2;
        return Promise.resolve('account-a');
      },
      adopt,
    });
    await expect(adoption).rejects.toBeInstanceOf(PersistenceIdentityMismatchError);
    expect(adopt).not.toHaveBeenCalled();
  });

  it('refuses when the token now belongs to another subject', async () => {
    const adopt = vi.fn();
    await expect(
      recheckServerSubjectBeforeSyncAdoption({
        partitionSubject: 'account-a',
        tokenSubject: () => 'account-b',
        readServerSubject: () => Promise.resolve('account-a'),
        adopt,
      }),
    ).rejects.toBeInstanceOf(PersistenceIdentityMismatchError);
    expect(adopt).not.toHaveBeenCalled();
  });

  it('aborts the adopt signal once another tab replaces the token mid-push', async () => {
    let tokenSubject = 'account-a';
    const pushed: string[] = [];
    await recheckServerSubjectBeforeSyncAdoption({
      partitionSubject: 'account-a',
      tokenSubject: () => tokenSubject,
      readServerSubject: () => Promise.resolve('account-a'),
      adopt: (fence) => {
        for (const item of ['one', 'two']) {
          if (!fence.owned()) return;
          pushed.push(item);
          tokenSubject = 'account-b';
        }
      },
    });
    expect(pushed).toEqual(['one']);
    expect.hasAssertions();
  });
});

describe.each([
  ['the web', AbortController, AbortSignal],
  ['a phone', PhoneAbortController, PhoneAbortSignal],
])('sync adoption with a signal of %s', (_name, controllerType, signalType) => {
  beforeEach(() => {
    vi.stubGlobal('AbortController', controllerType);
    vi.stubGlobal('AbortSignal', signalType);
  });

  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it('adopts while nobody aborts', async () => {
    const { signal } = new AbortController();
    await expect(
      recheckServerSubjectBeforeSyncAdoption({
        partitionSubject: 'account-a',
        signal,
        readServerSubject: () => Promise.resolve('account-a'),
        adopt: (fence) => fence.owned(),
      }),
    ).resolves.toBe(true);
  });

  it('does not adopt after an abort', async () => {
    const controller = new AbortController();
    controller.abort();
    const adopt = vi.fn();
    const adoption = recheckServerSubjectBeforeSyncAdoption({
      partitionSubject: 'account-a',
      signal: controller.signal,
      readServerSubject: () => Promise.resolve('account-a'),
      adopt,
    });
    await expect(adoption).rejects.toBeInstanceOf(NetworkError);
    await expect(adoption).rejects.toMatchObject({ aborted: true });
    expect(adopt).not.toHaveBeenCalled();
  });

  it('rejects with the identity mismatch when the lost fence aborts a request', async () => {
    let tokenSubject = 'account-a';
    const aborted = new Error('The operation was aborted.');
    const adoption = recheckServerSubjectBeforeSyncAdoption({
      partitionSubject: 'account-a',
      tokenSubject: () => tokenSubject,
      readServerSubject: () => Promise.resolve('account-a'),
      adopt: async (fence) => {
        const request = new Promise((_resolve, reject) => {
          fence.signal.addEventListener('abort', () => {
            reject(aborted);
          });
        });
        tokenSubject = 'account-b';
        fence.owned();
        await request;
      },
    });
    await expect(adoption).rejects.toBeInstanceOf(PersistenceIdentityMismatchError);
    await expect(adoption).rejects.toMatchObject({ cause: aborted });
  });

  it('keeps an error of the adoption while the identity stays', async () => {
    const failure = new Error('disk unavailable');
    await expect(
      recheckServerSubjectBeforeSyncAdoption({
        partitionSubject: 'account-a',
        readServerSubject: () => Promise.resolve('account-a'),
        adopt: () => Promise.reject(failure),
      }),
    ).rejects.toBe(failure);
  });
});
