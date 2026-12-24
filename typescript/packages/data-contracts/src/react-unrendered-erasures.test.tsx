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
} from './test-support/session-persistence.js';

const NOBODY = { profileId: undefined, sessionExpiredReason: undefined };
const NEWER_TOKEN = { ...ACCOUNT_A, tokenIssuedAt: 101, tokenId: 'newer' };

/** Opens the partition, reports each account as erased in one tick and then renders the end. */
async function endedAfterErasing(
  account: PersistenceSession['account'],
  refused: readonly NonNullable<PersistenceSession['account']>[],
  end: Pick<PersistenceSession, 'sessionExpiredReason' | 'erased'>,
) {
  const source = sessionExpiryClient();
  const { client } = source;
  const hook = renderSession({
    profileId: 'profile-a',
    account,
    sessionExpiredReason: undefined,
    client,
  });
  await waitUntil(() => {
    expect(hook.result.current.state.status).toBe('ready');
  });
  act(() => {
    for (const named of refused) {
      source.end({ reason: 'profile_erased', erased: { account: named } });
    }
    hook.rerender({ ...NOBODY, ...end, client });
  });
  const left = await hook.lifecycle.listSignedOutPartitions();
  return { ...hook, left: left.map(({ subject }) => subject) };
}

afterEach(cleanup);

describe('an erased account whose event was never rendered', () => {
  it.each(['refresh_rejected', 'refresh_unavailable', 'signed_out', 'account_changed'] as const)(
    'loses the data of its open profile when React renders %s instead',
    async (sessionExpiredReason) => {
      const { erase, left } = await endedAfterErasing(ACCOUNT_A, [ACCOUNT_A], {
        sessionExpiredReason,
      });

      expect(erase).toHaveBeenCalledExactlyOnceWith(
        expect.objectContaining({ subject: 'profile-a' }),
      );
      expect(left).toEqual([]);
    },
  );

  it('loses the data when React renders the erasure of another account', async () => {
    const { erase, left } = await endedAfterErasing(ACCOUNT_A, [ACCOUNT_A, ACCOUNT_B], {
      sessionExpiredReason: 'profile_erased',
      erased: { account: ACCOUNT_B },
    });

    expect(erase).toHaveBeenCalledOnce();
    expect(left).toEqual([]);
  });

  it.each([
    ['before', [ACCOUNT_A, NEWER_TOKEN]],
    ['after', [NEWER_TOKEN, ACCOUNT_A]],
  ])('loses the data when an older token is refused %s its own', async (_order, refused) => {
    const { erase, left } = await endedAfterErasing(NEWER_TOKEN, refused, {
      sessionExpiredReason: 'signed_out',
    });

    expect(erase).toHaveBeenCalledOnce();
    expect(left).toEqual([]);
  });

  it('keeps the data that a newer token confirmed', async () => {
    const { erase, left } = await endedAfterErasing(NEWER_TOKEN, [ACCOUNT_A], {
      sessionExpiredReason: 'signed_out',
    });

    expect(erase).not.toHaveBeenCalled();
    expect(left).toEqual(['profile-a']);
  });

  it('keeps the data of a profile without a recorded account', async () => {
    const { erase, left } = await endedAfterErasing(undefined, [ACCOUNT_A], {
      sessionExpiredReason: 'signed_out',
    });

    expect(erase).not.toHaveBeenCalled();
    expect(left).toEqual(['profile-a']);
  });
});
