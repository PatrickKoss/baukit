import { useAsyncAction } from '@baukit/async/react';
import type { NavigationProfile } from '@baukit/navigation';
import { useTranslation } from 'react-i18next';

import { useAppPreferences } from './app-shell';
import { useAuth } from './auth';
import { signOutWithPreferenceReset } from './preference-sign-out';
import type { AppRoute } from './routes';

/** Signs out and clears the preferences of the account from the screen first. */
export function useSignOut(): { readonly signOut: () => void; readonly signOutFailed: boolean } {
  const auth = useAuth();
  const { resetPreferenceIdentity } = useAppPreferences();
  const { run, state } = useAsyncAction(() =>
    signOutWithPreferenceReset({ resetPreferenceIdentity, signOut: auth.signOut }),
  );
  return {
    signOut: () => {
      run();
    },
    signOutFailed: state.status === 'failed',
  };
}

/** The menu behind the avatar. The app's own entries go before sign out, which stays last. */
export function useProfileMenu(): {
  readonly profile: NavigationProfile<AppRoute>;
  readonly signOutFailed: boolean;
} {
  const { t } = useTranslation('settings');
  const { signOut, signOutFailed } = useSignOut();
  return {
    signOutFailed,
    profile: {
      label: t('menu.profile'),
      initials: 'A',
      menu: [
        { id: 'profile', label: t('menu.profile'), href: '/profile' },
        { id: 'settings', label: t('menu.settings'), href: '/settings' },
        { id: 'sign-out', label: t('menu.signOut'), onSelect: signOut },
      ],
    },
  };
}
