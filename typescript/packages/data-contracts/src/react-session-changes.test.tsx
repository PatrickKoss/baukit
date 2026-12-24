// @vitest-environment jsdom
import { act, cleanup } from '@testing-library/react';
import { afterEach, describe, expect, it } from 'vitest';

import type { PersistenceSession } from './react.js';
import {
  ACCOUNT_A,
  ACCOUNT_B,
  renderSession,
  sessionExpiryClient,
  waitUntil,
  type SessionRender,
} from './test-support/session-persistence.js';

const A = { profileId: 'profile-a', account: ACCOUNT_A, sessionExpiredReason: undefined };
const B = { profileId: 'profile-b', account: ACCOUNT_B, sessionExpiredReason: undefined };
const NOBODY = { profileId: undefined, sessionExpiredReason: undefined };
const KEEPING_REASONS = [
  'refresh_rejected',
  'refresh_unavailable',
  'signed_out',
  'account_changed',
] as const;

async function opened(session: PersistenceSession) {
  const hook = renderSession(session);
  await waitUntil(() => {
    expect(hook.result.current.state).toMatchObject({
      status: 'ready',
      partition: { subject: session.profileId },
    });
  });
  return hook;
}

function shownPartitions(renders: readonly SessionRender[]): string[] {
  return renders.flatMap(({ state }) =>
    state.status === 'ready' ? [state.partition.subject] : [],
  );
}

afterEach(cleanup);

describe('the partition of the previous profile', () => {
  it('is in no render of the next profile', async () => {
    const { result, rerender, renders } = await opened(A);
    const before = renders.length;

    rerender(B);
    await waitUntil(() => {
      expect(result.current.state.status).toBe('ready');
    });

    const shown = shownPartitions(renders.slice(before));
    expect(new Set(shown)).toEqual(new Set(['profile-b']));
  });

  it.each([
    ['nobody is signed in', NOBODY],
    ['the session of the profile ended', { ...A, sessionExpiredReason: 'refresh_rejected' }],
  ] as const)('is in no render once %s', async (_name, session) => {
    const { rerender, renders, close } = await opened(A);
    const before = renders.length;

    rerender(session);
    await waitUntil(() => {
      expect(close).toHaveBeenCalledOnce();
    });

    expect(renders.length).toBeGreaterThan(before);
    expect(shownPartitions(renders.slice(before))).toEqual([]);
  });
});

describe('an end that erases nothing', () => {
  it.each(
    KEEPING_REASONS.flatMap((reason) => [
      { reason, named: 'profile', erased: { profileId: 'profile-a' } },
      { reason, named: 'account', erased: { account: ACCOUNT_A } },
    ]),
  )('keeps the data of the $named that $reason names', async ({ reason, erased }) => {
    const { client, end } = sessionExpiryClient();
    const { result, rerender, erase, lifecycle } = await opened({ ...A, client });

    act(() => {
      end({ reason, erased });
    });
    await lifecycle.listSignedOutPartitions();
    expect(result.current.state).toMatchObject({ partition: { subject: 'profile-a' } });
    rerender({ ...B, client });
    await waitUntil(() => {
      expect(result.current.state).toMatchObject({ partition: { subject: 'profile-b' } });
    });
    act(() => {
      end({ reason, erased });
    });

    await expect(lifecycle.listSignedOutPartitions()).resolves.toMatchObject([
      { subject: 'profile-a' },
    ]);
    expect(erase).not.toHaveBeenCalled();
  });
});
