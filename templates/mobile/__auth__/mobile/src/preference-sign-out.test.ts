import { describe, expect, it, jest } from '@jest/globals';

import { signOutWithPreferenceReset } from './preference-sign-out';

describe('preference sign-out', () => {
  it('resets the preference identity after signing out', async () => {
    const events: string[] = [];
    const resetPreferenceIdentity = jest.fn(() => {
      events.push('preferences:reset');
      return Promise.resolve();
    });
    const signOut = jest.fn(() => {
      events.push('auth:sign-out');
      return Promise.resolve({ providerLogout: 'completed' } as const);
    });

    await expect(signOutWithPreferenceReset({ resetPreferenceIdentity, signOut })).resolves.toEqual(
      { providerLogout: 'completed' },
    );
    expect(events).toEqual(['auth:sign-out', 'preferences:reset']);
  });

  it('keeps the preferences of an account that is still signed in', async () => {
    const resetPreferenceIdentity = jest.fn(() => Promise.resolve());

    await expect(
      signOutWithPreferenceReset({
        resetPreferenceIdentity,
        signOut: () => Promise.resolve(undefined),
      }),
    ).rejects.toThrow('The account is still signed in.');

    expect(resetPreferenceIdentity).not.toHaveBeenCalled();
  });

  it('keeps the preferences of an account that signed in meanwhile', async () => {
    const resetPreferenceIdentity = jest.fn(() => Promise.resolve());

    await signOutWithPreferenceReset({
      resetPreferenceIdentity,
      signOut: () => Promise.resolve({ providerLogout: 'unavailable', anotherSignedIn: true }),
    });

    expect(resetPreferenceIdentity).not.toHaveBeenCalled();
  });
});
