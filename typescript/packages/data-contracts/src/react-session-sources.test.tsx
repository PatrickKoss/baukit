// @vitest-environment jsdom
import { act, cleanup, renderHook } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';

import {
  ErasedProfileReports,
  PersistenceIdentityMismatchError,
  type ScopedPersistenceLifecycle,
} from './index.js';
import { useSessionPersistence, type PersistenceSession } from './react.js';
import {
  ACCOUNT_A,
  ACCOUNT_B,
  createLifecycle,
  sessionExpiryClient,
  waitUntil,
  type Persistence,
} from './test-support/session-persistence.js';

interface Sources extends PersistenceSession {
  readonly lifecycle: ScopedPersistenceLifecycle<Persistence>;
}

const ERASED_A = { profileId: 'profile-a', account: ACCOUNT_A };
const A = { ...ERASED_A, sessionExpiredReason: undefined };
const B = { profileId: 'profile-b', account: ACCOUNT_B, sessionExpiredReason: undefined };

/** Renders with one lifecycle and without event sources, then with another lifecycle and both sources. */
async function replaced() {
  const first = createLifecycle();
  const second = createLifecycle();
  const { client, end } = sessionExpiryClient();
  const otherErasures = new ErasedProfileReports();
  const sources = { lifecycle: second.lifecycle, client, otherErasures };
  const initialProps: Sources = { ...A, lifecycle: first.lifecycle };
  const hook = renderHook(
    ({ lifecycle, ...session }: Sources) => useSessionPersistence(lifecycle, session),
    { initialProps },
  );
  const open = (subject: string) =>
    waitUntil(() => {
      expect(hook.result.current.state).toMatchObject({ status: 'ready', partition: { subject } });
    });
  await open('profile-a');
  hook.rerender({ ...A, ...sources });
  await waitUntil(() => {
    expect(second.lifecycle.current()).toBeDefined();
  });
  await open('profile-a');
  return { ...hook, first, second, sources, open, end, otherErasures };
}

afterEach(cleanup);

describe('useSessionPersistence after its lifecycle and event sources changed', () => {
  it('shows and clears the partition of the new lifecycle', async () => {
    const { result, first, second } = await replaced();
    expect(result.current.state).toBe(second.lifecycle.state);

    await act(() => result.current.clear());

    expect(second.close).toHaveBeenCalledOnce();
    expect(first.close).not.toHaveBeenCalled();
    expect(result.current.state.status).toBe('signed-out');
  });

  it('erases and blocks in the new lifecycle', async () => {
    const { result, first, second } = await replaced();
    const error = new PersistenceIdentityMismatchError();

    await act(() => result.current.erase('profile-a'));
    await act(() => result.current.blockIdentityMismatch('profile-a', error));

    expect(second.erase).toHaveBeenCalledOnce();
    expect(first.erase).not.toHaveBeenCalled();
    expect(result.current.state).toEqual({ status: 'blocked', reason: 'identity-mismatch', error });
  });

  it('erases the profile that the new client reports', async () => {
    const { first, second, end } = await replaced();

    act(() => {
      end({ reason: 'profile_erased', erased: ERASED_A });
    });

    await waitUntil(() => {
      expect(second.erase).toHaveBeenCalledOnce();
    });
    expect(first.erase).not.toHaveBeenCalled();
  });

  it('erases the profile that the new reports name', async () => {
    const { rerender, first, second, sources, open, otherErasures } = await replaced();
    rerender({ ...B, ...sources });
    await open('profile-b');

    otherErasures.report(ERASED_A);

    await waitUntil(() => {
      expect(second.erase).toHaveBeenCalledOnce();
    });
    expect(first.erase).not.toHaveBeenCalled();
  });
});

it('leaves a report to the next listener once it unmounted', async () => {
  const { unmount, otherErasures } = await replaced();
  const next = vi.fn();

  unmount();
  otherErasures.report(ERASED_A);
  otherErasures.subscribe(next);

  expect(next).toHaveBeenCalledExactlyOnceWith(ERASED_A);
});
