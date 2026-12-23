import { afterEach, describe, expect, it, jest } from '@jest/globals';
import {
  PersistenceIdentityMismatchError,
  recheckServerSubjectBeforeSyncAdoption,
} from '@baukit/data-contracts';

let mockSession: { readonly accessToken: string } | undefined;
jest.mock('./auth', () => ({ authClient: { session: () => mockSession } }));

import { apiSessionSubject, confirmApiSession } from './api-session';

function confirm(profileId: string) {
  mockSession = { accessToken: 'token' };
  confirmApiSession({ accessToken: 'token', profileId });
}

afterEach(() => {
  mockSession = undefined;
});

describe('the profile of the API session', () => {
  it.each([
    ['another account signs in', { accessToken: 'token-of-another-account' }],
    ['the session ends', undefined],
  ])('is unset in the tick in which %s', (_change, next) => {
    confirm('profile-a');
    expect(apiSessionSubject()).toBe('profile-a');
    mockSession = next;
    expect(apiSessionSubject()).toBeUndefined();
  });

  it('ignores a confirmation for a token the session no longer has', () => {
    mockSession = { accessToken: 'token-of-another-account' };
    confirmApiSession({ accessToken: 'token', profileId: 'profile-a' });
    expect(apiSessionSubject()).toBeUndefined();
  });
});

describe('sync adoption token fence', () => {
  it('refuses adoption when the API session belongs to another profile', async () => {
    confirm('profile-b');
    const adopt = jest.fn();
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
    confirm('profile-a');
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
