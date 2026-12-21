import { useAsyncAction } from '@baukit/async/react';
import type { NavigationProfile } from '@baukit/navigation';
import { useTranslation } from 'react-i18next';

import { useAppPreferences } from './app-shell';
import { useAuth } from './auth';
import { useNextAccount } from './next-account';
import { signOutWithPreferenceReset } from './preference-sign-out';
import type { AppRoute } from './routes';

/** Signs out and then clears the preferences of the account from the screen. */
export function useSignOut(): {
  readonly signOut: () => void;
  readonly signOutFailed: boolean;
  readonly signingOut: boolean;
} {
  const auth = useAuth();
  const { resetPreferenceIdentity } = useAppPreferences();
  const { run, state, reset } = useAsyncAction(() =>
    signOutWithPreferenceReset({ resetPreferenceIdentity, signOut: auth.signOut }),
  );
  useNextAccount(auth.subject, reset);
  const signingOut = auth.signingOut === true || state.status === 'running';
  return {
    signOut: () => {
      if (!signingOut) run();
    },
    signOutFailed: state.status === 'failed',
    signingOut,
  };
}

/** The menu behind the avatar. The app's own entries go before sign out, which stays last. */
export function useProfileMenu(): {
  readonly profile: NavigationProfile<AppRoute>;
  readonly signInStopped: boolean;
  readonly signOutFailed: boolean;
  readonly signingOut: boolean;
} {
  const { t } = useTranslation('settings');
  const { signInStopped = false } = useAuth();
  const { signOut, signOutFailed, signingOut } = useSignOut();
  return {
    signInStopped,
    signOutFailed,
    signingOut,
    profile: {
      label: t('menu.profile'),
      initials: 'A',
      menu: [
        { id: 'profile', label: t('menu.profile'), href: '/profile' },
        { id: 'settings', label: t('menu.settings'), href: '/settings' },
        {
          id: 'sign-out',
          label: signingOut ? t('signingOut') : t('menu.signOut'),
          disabled: signingOut,
          onSelect: signOut,
        },
      ],
    },
  };
}
