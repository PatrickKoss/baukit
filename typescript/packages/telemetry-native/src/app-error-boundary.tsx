import { useEffect, type ReactElement, type ReactNode } from 'react';
import { TelemetryErrorBoundary, type TelemetryClient } from '@baukit/telemetry-web/core';
import { AccessibilityInfo, Pressable, StyleSheet, Text, View } from 'react-native';

export interface FailureCopy {
  readonly title: string;
  readonly detail: string;
  /** Label of the button that renders the app again. */
  readonly retry: string;
}

export interface FailureColors {
  readonly background: string;
  readonly text: string;
  readonly accent: string;
  readonly onAccent: string;
}

interface FailureScreenProps {
  readonly copy: FailureCopy;
  readonly colors: FailureColors;
  readonly onRetry: () => void;
}

export interface AppErrorBoundaryProps {
  readonly telemetry: Pick<TelemetryClient, 'captureError'>;
  readonly copy: FailureCopy;
  readonly colors: FailureColors;
  readonly children?: ReactNode;
}

/** The app's root error boundary. Reports a render error, then offers to render the app again. */
export function AppErrorBoundary({
  telemetry,
  copy,
  colors,
  children,
}: AppErrorBoundaryProps): ReactElement {
  return (
    <TelemetryErrorBoundary
      client={telemetry}
      fallback={(reset) => <FailureScreen copy={copy} colors={colors} onRetry={reset} />}
    >
      {children}
    </TelemetryErrorBoundary>
  );
}

function FailureScreen({ copy, colors, onRetry }: FailureScreenProps): ReactElement {
  useEffect(() => {
    AccessibilityInfo.announceForAccessibility(copy.title);
  }, [copy.title]);
  const color = { color: colors.text };
  return (
    <View accessibilityRole="alert" style={[styles.screen, { backgroundColor: colors.background }]}>
      <Text accessibilityRole="header" style={[styles.title, color]}>
        {copy.title}
      </Text>
      <Text style={color}>{copy.detail}</Text>
      <Pressable
        accessibilityRole="button"
        onPress={onRetry}
        style={[styles.button, { backgroundColor: colors.accent }]}
      >
        <Text style={[styles.label, { color: colors.onAccent }]}>{copy.retry}</Text>
      </Pressable>
    </View>
  );
}

const styles = StyleSheet.create({
  screen: { flex: 1, gap: 16, justifyContent: 'center', padding: 24 },
  title: { fontSize: 20, fontWeight: '700' },
  button: { minHeight: 48, justifyContent: 'center', borderRadius: 12, paddingHorizontal: 16 },
  label: { fontWeight: '700' },
});
