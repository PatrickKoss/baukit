{% if context.pwa and not context.web %}import { unverifiedTokenAccount } from '@baukit/api-runtime';
import { fakeAccessToken } from '@baukit/api-runtime/testing';
import type { ErasedProfile } from '@baukit/auth-web';
import { expect, it } from '@jest/globals';

import { otherErasures } from '../erased-profiles';
import { browserSignInClient, type BrowserProviderClient } from './browser-client';

it('reports a profile that another tab erased before this sign-in', async () => {
  const erased = { profileId: 'profile-a' };
  const tab: { tell?: (erased: ErasedProfile) => void } = {};
  const client = browserSignInClient(() => ({
    login: () => Promise.resolve(),
    handleCallback: () => Promise.resolve(false),
    accessToken: () => Promise.resolve(fakeAccessToken({ sub: 'user_1' })),
    subscribeSessionExpired: () => () => undefined,
    onOtherProfileErased: (listener) => {
      tab.tell = listener;
      return () => undefined;
    },
    logout: () => Promise.resolve(true),
    clearSession: () => undefined,
  }));
  await client.initialize();
  const reports: ErasedProfile[] = [];
  const stop = otherErasures.subscribe((report) => reports.push(report));

  tab.tell?.(erased);

  expect(reports).toEqual([erased]);
  expect(client.session()?.subject).toBe('user_1');
  stop();
});

it('passes on whose data goes when the refresh is refused for an erased profile', () => {
  type Listener = Parameters<BrowserProviderClient['subscribeSessionExpired']>[0];
  const tab: { expire?: Listener } = {};
  const client = browserSignInClient(() => ({
    login: () => Promise.resolve(),
    handleCallback: () => Promise.resolve(false),
    accessToken: () => Promise.resolve(undefined),
    subscribeSessionExpired: (listener) => {
      tab.expire = listener;
      return () => undefined;
    },
    logout: () => Promise.resolve(true),
    clearSession: () => undefined,
  }));
  const events: unknown[] = [];
  client.subscribeSessionExpired((event) => events.push(event));
  const account = unverifiedTokenAccount(fakeAccessToken({ sub: 'user_1' }));
  const event = {
    type: 'session-expired',
    reason: 'profile_erased',
    erased: { account },
  } as const;

  tab.expire?.(event);

  expect(events).toEqual([event]);
});
{% endif %}