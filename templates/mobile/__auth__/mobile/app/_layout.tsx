import type { ReactElement } from 'react';
import { Text } from 'react-native';
import { Stack } from 'expo-router';
import type { SessionExpiredReason } from '@baukit/auth-native';
import { useWebHistorySnapshot } from '@baukit/navigation/expo-router';
import { installNativeErrorHandlers } from '@baukit/telemetry-native';

import { telemetry } from '../src/api';
import { AppShell } from '../src/app-shell';
import { AuthProvider, useAuth } from '../src/auth';
import { useAccountConsent } from '../src/consent';
import { AuthenticatedLocalDataProvider } from '../src/local-data';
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
  const { profile, error } = useServerProfile(auth.accessToken, auth.subject);
  const signedIn = auth.accessToken !== undefined;
  const accountConsent = useAccountConsent(signedIn || !auth.ready, profile?.id);
  return (
    <AppShell
      accountConsent={accountConsent}
      preferenceSubjectId={profile?.id ?? null}
      telemetry={telemetry}
    >
      <AppNavigator
        signedIn={signedIn}
        sessionExpiredReason={auth.sessionExpiredReason}
        profileId={profile?.id}
        profileError={error}
      />
    </AppShell>
  );
}

function AppNavigator({
  signedIn,
  sessionExpiredReason,
  profileId,
  profileError,
}: {
  readonly signedIn: boolean;
  readonly sessionExpiredReason: SessionExpiredReason | undefined;
  readonly profileId: string | undefined;
  readonly profileError: Error | undefined;
}) {
  const { theme } = useTheme();
  useSignInReturn(signedIn);
  useWebHistorySnapshot();
  const screenOptions = {
    contentStyle: { backgroundColor: theme.color.background },
    headerStyle: { backgroundColor: theme.color.surface },
    headerTintColor: theme.color.text,
  };
  return (
    <AuthenticatedLocalDataProvider
      sessionExpiredReason={sessionExpiredReason}
      profileId={profileId}
    >
      {profileError === undefined ? null : (
        <Text accessibilityRole="alert">{profileError.message}</Text>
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
