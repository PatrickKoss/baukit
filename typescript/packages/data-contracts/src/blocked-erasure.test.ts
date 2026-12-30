import { describe, expect, it, vi } from 'vitest';

import { recordScopedPersistenceErasure } from './index.js';
import {
  account,
  DAY,
  deviceWithTwoAccounts,
  NAMESPACE,
} from './test-support/accounts-on-device.js';

describe('an erasure that blocks the app', () => {
  it('is told apart from a store that does not open when an earlier run left it behind', async () => {
    const { registry, start, left } = await deviceWithTwoAccounts();
    await recordScopedPersistenceErasure({ namespace: NAMESPACE, registry, subject: 'profile-a' });
    const failure = new Error('busy');
    const erase = vi.fn(() => Promise.reject(failure));
    const app = start({ erase });

    await expect(app.selectSubject('profile-a')).rejects.toThrow('busy');

    expect(app.state).toEqual({
      status: 'blocked',
      reason: 'unfinished-erasure-failed',
      subject: 'profile-a',
      error: failure,
    });
    expect(await left()).toEqual(['profile-a', 'profile-b']);
  });

  it('is finished when the account signs in again', async () => {
    const { registry, start, left, partitions } = await deviceWithTwoAccounts();
    await recordScopedPersistenceErasure({ namespace: NAMESPACE, registry, subject: 'profile-a' });
    let isBusy = true;
    const app = start({
      erase: ({ storeName }) => {
        if (isBusy) return Promise.reject(new Error('busy'));
        partitions.delete(storeName);
        return Promise.resolve();
      },
    });
    await expect(app.selectSubject('profile-a')).rejects.toThrow('busy');
    isBusy = false;

    await app.selectSubject('profile-a');

    expect(app.state).toMatchObject({ reason: 'profile-erased', cleanup: 'complete' });
    expect(await left()).toEqual(['profile-b']);
  });

  it.each([
    ['the account', { account: account('a', DAY + 1) }],
    ['the profile', { profileId: 'profile-a', account: account('a', DAY + 1) }],
  ])('names the profile after a refused sign-in that names %s', async (_named, erased) => {
    const { start } = await deviceWithTwoAccounts();
    const failure = new Error('busy');
    const app = start({ erase: () => Promise.reject(failure) });

    await expect(app.handleAccountErased(erased)).rejects.toThrow('busy');

    expect(app.state).toEqual({
      status: 'blocked',
      reason: 'account-erasure-failed',
      subject: 'profile-a',
      error: failure,
    });
  });

  it('names no profile when nothing says which one the refused account has', async () => {
    const { registry, start } = await deviceWithTwoAccounts();
    const app = start();
    vi.spyOn(registry, 'read').mockRejectedValue(new Error('unreadable'));

    await expect(app.handleAccountErased({ account: account('a', DAY + 1) })).rejects.toThrow(
      'unreadable',
    );

    expect(app.state).toMatchObject({ reason: 'account-erasure-failed', subject: undefined });
  });
});
