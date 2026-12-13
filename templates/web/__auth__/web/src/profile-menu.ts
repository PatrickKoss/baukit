import type { NavigationProfile } from '@baukit/navigation';
import type { SettingsLabels } from '@baukit/preferences-core/settings';

import type { AuthSession } from './auth-session';
import type { AppRoute } from './routes';
import { SETTINGS_HREF } from './settings/page';

/** The menu behind the avatar. The app's own entries go before sign out, which stays last. */
export function profileMenu(
  labels: SettingsLabels['menu'],
  session: Pick<AuthSession, 'authenticated' | 'signOut'>,
): NavigationProfile<AppRoute> {
  const signOut = {
    id: 'sign-out',
    label: labels.signOut,
    onSelect: () => {
      void session.signOut();
    },
  };
  return {
    label: labels.profile,
    initials: 'A',
    menu: [
      { id: 'profile', label: labels.profile, href: '/#identity-title' },
      { id: 'settings', label: labels.settings, href: SETTINGS_HREF },
      ...(session.authenticated ? [signOut] : []),
    ],
  };
}
