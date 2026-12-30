import type { ReactElement } from 'react';
import { Stack } from 'expo-router';
import { pageOfOneRecord, useWebHistorySnapshot } from '@baukit/navigation/expo-router';
{% if context.pwa and not context.web %}import { reportLoadedFiles } from '@baukit/pwa-web';
{% endif %}import { installNativeErrorHandlers } from '@baukit/telemetry-native';

import { telemetry } from '../src/api';
import { AppShell } from '../src/app-shell';
import { barTitleOptions } from '../src/bar-title';
import { useTheme } from '../src/theme';

const tabOptions = { headerShown: false };

installNativeErrorHandlers(telemetry);
{% if context.pwa and not context.web %}reportLoadedFiles();
{% endif %}
export default function RootLayout(): ReactElement {
  return (
    <AppShell telemetry={telemetry}>
      <RootNavigator />
    </AppShell>
  );
}

function RootNavigator() {
  const { theme } = useTheme();
  useWebHistorySnapshot();
  const screenOptions = {
    contentStyle: { backgroundColor: theme.color.background },
    headerStyle: { backgroundColor: theme.color.surface },
    headerTintColor: theme.color.text,
    ...barTitleOptions(),
  };
  return (
    <Stack screenOptions={screenOptions} screenLayout={pageOfOneRecord}>
      <Stack.Screen name="(tabs)" options={tabOptions} />
    </Stack>
  );
}
