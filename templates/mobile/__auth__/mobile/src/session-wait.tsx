{% if context.pwa and not context.web %}import { useState, type ReactElement } from 'react';
import { ActivityIndicator, Platform, StyleSheet, Text, View } from 'react-native';
import { useTranslation } from 'react-i18next';

import type { ProductAuth } from './auth';
import { useTheme } from './theme';

type SessionStart = Pick<ProductAuth, 'finishingSignIn' | 'ready' | 'sessionUnavailable'>;

/**
 * Whether the web build still restores the session of its page load and has nothing to say about it.
 * The root layout then shows `SessionWait` in place of its screens. Otherwise the route guard leaves
 * the opened page for the sign-in screen, and the tabs mount their start page on the way back.
 */
export function useSessionWait({
  finishingSignIn,
  ready,
  sessionUnavailable,
}: SessionStart): boolean {
  const isOver =
    Platform.OS !== 'web' || ready || finishingSignIn === true || sessionUnavailable === true;
  const [wasOver, setWasOver] = useState(isOver);
  if (isOver && !wasOver) setWasOver(true);
  return !isOver && !wasOver;
}

export function SessionWait(): ReactElement {
  const { t } = useTranslation('settings');
  const { color, font, space } = useTheme().theme;
  const text = { ...font.regular, color: color.text };
  return (
    <View style={[styles.page, { backgroundColor: color.background, gap: space.small }]}>
      <ActivityIndicator color={color.accentControl} />
      <Text accessibilityLiveRegion="polite" style={text}>
        {t('preparingSignIn')}
      </Text>
    </View>
  );
}

const styles = StyleSheet.create({
  page: { alignItems: 'center', flex: 1, justifyContent: 'center' },
});
{% endif %}