import { StyleSheet, type TextStyle, type ViewStyle } from 'react-native';
import { lineHeightStyle } from '@baukit/navigation/native';

import type { AppTheme } from './theme';

type ProductScreenStyles = Record<'safeArea' | 'page' | 'card', ViewStyle> &
  Record<'eyebrow' | 'title' | 'subtitle' | 'sectionTitle' | 'error' | 'muted', TextStyle>;
type TitledScreenStyles = Record<'screen' | 'page', ViewStyle> &
  Record<'title' | 'text', TextStyle>;

const MUTED_LINE_HEIGHT = 21;

export function mutedTextStyle(theme: AppTheme): TextStyle {
  return { color: theme.color.muted, ...lineHeightStyle(MUTED_LINE_HEIGHT) };
}

/** The styles of a screen that opens with the product name, and of its cards. */
export function productScreenStyles(theme: AppTheme): ProductScreenStyles {
  return StyleSheet.create({
    safeArea: { flex: 1, backgroundColor: theme.color.background },
    page: { gap: theme.space.medium, padding: theme.space.large },
    eyebrow: { color: theme.color.accentText, fontSize: 12, fontWeight: '700', letterSpacing: 1.5 },
    title: { color: theme.color.text, fontSize: 34, fontWeight: '700' },
    subtitle: { color: theme.color.muted, fontSize: 16 },
    card: {
      gap: theme.space.small,
      padding: theme.space.medium,
      backgroundColor: theme.color.surface,
      borderRadius: theme.radius.card,
    },
    sectionTitle: { color: theme.color.text, fontSize: 18, fontWeight: '700' },
    error: { color: theme.color.error },
    muted: mutedTextStyle(theme),
  });
}

/** The styles of a screen that opens with its own title. */
export function titledScreenStyles(theme: AppTheme): TitledScreenStyles {
  return StyleSheet.create({
    screen: { flex: 1, backgroundColor: theme.color.background },
    page: { gap: theme.space.medium, padding: theme.space.large },
    title: { color: theme.color.text, fontSize: 28, fontWeight: '700' },
    text: { color: theme.color.text },
  });
}
