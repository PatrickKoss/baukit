import type { ReactElement } from 'react';
import { Stack } from 'expo-router';
import { unverifiedTokenAccount } from '@baukit/api-runtime';
import type { PersistenceSession } from '@baukit/data-contracts/react';
import { useWebHistorySnapshot } from '@baukit/navigation/expo-router';
{% if context.pwa and not context.web %}import { reportLoadedFiles } from '@baukit/pwa-web';
{% endif %}import { installNativeErrorHandlers } from '@baukit/telemetry-native';

import { telemetry } from '../src/api';
import { AppShell } from '../src/app-shell';
import { authClient, AuthProvider, useAuth } from '../src/auth';
import { barTitleOptions } from '../src/bar-title';
import { BelowNotice } from '../src/below-notice';
import { useAccountConsent } from '../src/consent';
import { AuthenticatedLocalDataProvider } from '../src/local-data';
import { useAccountGuard } from '../src/next-account';
import { pageOfOneAccount } from '../src/page-of-one-account';
import { ProfileFailure } from '../src/profile-failure';
import { useServerProfile } from '../src/server-profile';
{% if context.pwa and not context.web %}import { SessionWait, useSessionWait } from '../src/session-wait';
{% endif %}import { useLinkForOneAccount, useSignInReturn } from '../src/sign-in-return';
import { useTheme } from '../src/theme';
{% if context.pwa and not context.web %}import { useWebSignInReturn } from '../src/web-sign-in-return';
{% endif %}
const groupOptions = { headerShown: false };

type NoticePage = Parameters<typeof pageOfOneAccount>[0] & {
  readonly options: { readonly headerShown?: boolean | undefined };
};

installNativeErrorHandlers(telemetry);
{% if context.pwa and not context.web %}reportLoadedFiles();
{% endif %}
export default function RootLayout(): ReactElement {
  return (
    <AuthProvider>
      <AuthGate />
    </AuthProvider>
  );
}

function AuthGate() {
  const auth = useAuth();
  const { profileId, profile, error, retry } = useServerProfile(
    auth.accessToken,
    auth.subject,
    auth.ready,
  );
  const signedIn = auth.accessToken !== undefined;
{% if context.pwa and not context.web %}  const waitsForSession = useSessionWait(auth);
{% endif %}  const showsScreens = useAccountGuard(auth.subject) && signedIn;
  useLinkForOneAccount(signedIn ? auth.subject : undefined);
{% if context.pwa and not context.web %}  useWebSignInReturn(showsScreens, auth);
{% endif %}  const persistence = {
    profileId,
    profileConfirmed: profile !== undefined,
    account: auth.accessToken === undefined ? undefined : unverifiedTokenAccount(auth.accessToken),
    sessionExpiredReason: auth.sessionExpiredReason,
    erased: auth.erased,
    client: authClient,
  };
  const accountConsent = useAccountConsent(
    signedIn || !auth.ready,
    profile?.id,
    error !== undefined || auth.sessionUnavailable === true,
  );
  return (
    <AppShell
      accountConsent={accountConsent}
      preferenceSubjectId={profileId ?? null}
      telemetry={telemetry}
    >
      <AppNavigator
        signedIn={showsScreens}
        authReady={auth.ready}
{% if context.pwa and not context.web %}        waitsForSession={waitsForSession}
{% endif %}        persistence={persistence}
        profileError={error}
        onRetryProfile={retry}
      />
    </AppShell>
  );
}

function AppNavigator({
  signedIn,
  authReady,
{% if context.pwa and not context.web %}  waitsForSession,
{% endif %}  persistence,
  profileError,
  onRetryProfile,
}: {
  readonly signedIn: boolean;
  readonly authReady: boolean;
{% if context.pwa and not context.web %}  readonly waitsForSession: boolean;
{% endif %}  readonly persistence: PersistenceSession;
  readonly profileError: Error | undefined;
  readonly onRetryProfile: () => void;
}) {
  const { theme } = useTheme();
  useSignInReturn(signedIn, authReady);
  useWebHistorySnapshot();
  const screenOptions = {
    contentStyle: { backgroundColor: theme.color.background },
    headerStyle: { backgroundColor: theme.color.surface },
    headerTintColor: theme.color.text,
    ...barTitleOptions(),
  };
  const layoutWithNotice = (page: NoticePage) => {
    const failed = profileError !== undefined;
    const hasHeader = page.options.headerShown !== false;
    return (
      <>
        {failed ? (
          <ProfileFailure error={profileError} onRetry={onRetryProfile} belowHeader={hasHeader} />
        ) : null}
        <BelowNotice shown={failed && !hasHeader}>{pageOfOneAccount(page)}</BelowNotice>
      </>
    );
  };
{% if context.pwa and not context.web %}  if (waitsForSession) {
    return (
      <AuthenticatedLocalDataProvider {...persistence}>
        <SessionWait />
      </AuthenticatedLocalDataProvider>
    );
  }
{% endif %}  return (
    <AuthenticatedLocalDataProvider {...persistence}>
      <Stack screenOptions={screenOptions} screenLayout={layoutWithNotice}>
        <Stack.Protected guard={!signedIn}>
          <Stack.Screen name="(auth)" options={groupOptions} />
        </Stack.Protected>
        <Stack.Protected guard={signedIn}>
          <Stack.Screen name="(tabs)" options={groupOptions} />
{% if context.backend %}          <Stack.Screen name="settings/activity" />
          <Stack.Screen name="settings/permissions" />
{% endif %}        </Stack.Protected>
      </Stack>
    </AuthenticatedLocalDataProvider>
  );
}
