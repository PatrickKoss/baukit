import { afterEach, describe, expect, it, vi } from 'vitest';
import {
  PersistenceIdentityMismatchError,
  recheckServerSubjectBeforeSyncAdoption,
} from '@baukit/data-contracts';

import { apiSessionSubject, confirmApiSession, endApiSession } from './api-session';

afterEach(() => {
  endApiSession();
});

describe('sync adoption token fence', () => {
  it('refuses adoption when the API session belongs to another profile', async () => {
    confirmApiSession()('profile-b');
    const adopt = vi.fn();
    await expect(
      recheckServerSubjectBeforeSyncAdoption({
        partitionSubject: 'profile-a',
        tokenSubject: apiSessionSubject,
        readServerSubject: () => Promise.resolve('profile-a'),
        adopt,
      }),
    ).rejects.toBeInstanceOf(PersistenceIdentityMismatchError);
    expect(adopt).not.toHaveBeenCalled();
  });

  it('adopts when the API session matches the partition', async () => {
    confirmApiSession()('profile-a');
    await expect(
      recheckServerSubjectBeforeSyncAdoption({
        partitionSubject: 'profile-a',
        tokenSubject: apiSessionSubject,
        readServerSubject: () => Promise.resolve('profile-a'),
        adopt: () => 'adopted',
      }),
    ).resolves.toBe('adopted');
  });
});
