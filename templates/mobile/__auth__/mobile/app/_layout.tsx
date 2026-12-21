import type { ReactElement } from 'react';
import { Stack } from 'expo-router';
import type { SessionExpiredReason } from '@baukit/auth-native';
import { useWebHistorySnapshot } from '@baukit/navigation/expo-router';
import { installNativeErrorHandlers } from '@baukit/telemetry-native';

import { telemetry } from '../src/api';
import { AppShell } from '../src/app-shell';
import { AuthProvider, useAuth } from '../src/auth';
import { useAccountConsent } from '../src/consent';
import { AuthenticatedLocalDataProvider } from '../src/local-data';
import { ProfileFailure } from '../src/profile-failure';
import { useServerProfile } from '../src/server-profile';
import { useSignInReturn } from '../src/sign-in-return';
import { useTheme } from '../src/theme';

const groupOptions = { headerShown: false };

installNativeErrorHandlers(telemetry);

export default function RootLayout(): ReactElement {
  return (
    <AuthProvider>
      <AuthGate />
    </AuthProvider>
  );
}

function AuthGate() {
  const auth = useAuth();
  const { profile, error, retry } = useServerProfile(auth.accessToken, auth.subject);
  const signedIn = auth.accessToken !== undefined;
  const accountConsent = useAccountConsent(
    signedIn || !auth.ready,
    profile?.id,
    error !== undefined,
  );
  return (
    <AppShell
      accountConsent={accountConsent}
      preferenceSubjectId={profile?.id ?? null}
      telemetry={telemetry}
    >
      <AppNavigator
        signedIn={signedIn}
        authReady={auth.ready}
        sessionExpiredReason={auth.sessionExpiredReason}
        accountKey={auth.subject}
        profileId={profile?.id}
        profileError={error}
        onRetryProfile={retry}
      />
    </AppShell>
  );
}

function AppNavigator({
  signedIn,
  authReady,
  sessionExpiredReason,
  accountKey,
  profileId,
  profileError,
  onRetryProfile,
}: {
  readonly signedIn: boolean;
  readonly authReady: boolean;
  readonly sessionExpiredReason: SessionExpiredReason | undefined;
  readonly accountKey: string | undefined;
  readonly profileId: string | undefined;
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
  };
  return (
    <AuthenticatedLocalDataProvider
      sessionExpiredReason={sessionExpiredReason}
      accountKey={accountKey}
      profileId={profileId}
    >
      {profileError === undefined ? null : (
        <ProfileFailure error={profileError} onRetry={onRetryProfile} />
      )}
      <Stack screenOptions={screenOptions}>
        <Stack.Protected guard={!signedIn}>
          <Stack.Screen name="(auth)" options={groupOptions} />
        </Stack.Protected>
        <Stack.Protected guard={signedIn}>
          <Stack.Screen name="(tabs)" options={groupOptions} />
        </Stack.Protected>
      </Stack>
    </AuthenticatedLocalDataProvider>
  );
}
