import { useEffect, type ReactElement, type ReactNode } from 'react';
import { AppErrorBoundary, type TelemetryClient } from '@baukit/telemetry-native';
import { announce } from '@baukit/a11y-core';
import { useTranslation } from 'react-i18next';
import { StyleSheet, Text, View } from 'react-native';

import { apiAvailability, type ApiAvailabilityStore } from './api-availability';
import { formatRetryTime, useApiAvailability } from './api-status';
import { useTheme, type AppTheme } from './theme';

/** Announces the API cooldown politely; renders nothing while the API is reachable. */
export function ApiUnavailableBanner({
  store = apiAvailability,
}: {
  readonly store?: ApiAvailabilityStore;
}): ReactElement | null {
  const retryAt = useApiAvailability(store);
  const { t, i18n } = useTranslation('status');
  const { theme } = useTheme();
  const message =
    retryAt === undefined
      ? undefined
      : t('unavailable').replace('{time}', formatRetryTime(retryAt, i18n.language));
  useEffect(() => {
    if (message !== undefined) announce(message);
  }, [message]);
  if (message === undefined) return null;
  const styles = createStyles(theme);
  return (
    <View accessible style={styles.banner}>
      <Text style={styles.bannerText}>{message}</Text>
    </View>
  );
}

/** The root error boundary with the app's text and colors. */
export function ThemedErrorBoundary({
  telemetry,
  children,
}: {
  readonly telemetry: Pick<TelemetryClient, 'captureError'>;
  readonly children: ReactNode;
}): ReactElement {
  const { t } = useTranslation('status');
  const { theme } = useTheme();
  const copy = { title: t('crashed'), detail: t('crashedDetail'), retry: t('retry') };
  return (
    <AppErrorBoundary telemetry={telemetry} copy={copy} colors={theme.color}>
      {children}
    </AppErrorBoundary>
  );
}

function createStyles(theme: AppTheme) {
  return StyleSheet.create({
    banner: {
      paddingHorizontal: theme.space.medium,
      paddingVertical: theme.space.small,
      borderBottomWidth: StyleSheet.hairlineWidth,
      borderColor: theme.color.border,
      backgroundColor: theme.color.surface,
    },
    bannerText: {
      ...theme.font.regular,
      color: theme.color.text,
    },
  });
}
