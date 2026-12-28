{% if context.pwa and not context.web %}import { fakeAccessToken } from '@baukit/api-runtime/testing';
import type { ErasedProfile } from '@baukit/auth-web';
import { expect, it } from '@jest/globals';

import { otherErasures } from '../erased-profiles';
import { browserSignInClient } from './browser-client';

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
{% endif %}