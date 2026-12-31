import { Platform, StyleSheet } from 'react-native';

import { mutedTextStyle, titledScreenStyles } from '../screen-styles';
import { useTheme, type AppTheme } from '../theme';
import { TOUCH_TARGET } from '../touch-target';

const BOX_SIZE = 24;
const DIALOG_WIDTH = 560;
const FIXED_WIDTH_FONT = Platform.select({ ios: 'Menlo', default: 'monospace' });

export type PermissionStyles = ReturnType<typeof createPageStyles> &
  ReturnType<typeof createDialogStyles>;

export function usePermissionStyles(): PermissionStyles {
  const { theme } = useTheme();
  return { ...createPageStyles(theme), ...createDialogStyles(theme) };
}

function createPageStyles(theme: AppTheme) {
  return {
    ...titledScreenStyles(theme),
    ...StyleSheet.create({
      muted: mutedTextStyle(theme),
      error: { ...theme.font.regular, color: theme.color.error },
      done: { ...theme.font.semibold, color: theme.color.accentText },
      section: {
        gap: theme.space.medium,
        padding: theme.space.medium,
        borderColor: theme.color.border,
        borderRadius: theme.radius.card,
        borderWidth: 1,
      },
      sectionTitle: { ...theme.font.bold, color: theme.color.text, fontSize: 18 },
      card: {
        gap: theme.space.small,
        padding: theme.space.medium,
        backgroundColor: theme.color.surface,
        borderRadius: theme.radius.card,
      },
      name: { ...theme.font.semibold, color: theme.color.text, fontSize: 17 },
      quote: {
        borderColor: theme.color.border,
        borderStartWidth: 3,
        paddingStart: theme.space.small,
      },
      actions: { flexDirection: 'row', flexWrap: 'wrap', gap: theme.space.small },
      token: { color: theme.color.text, fontFamily: FIXED_WIDTH_FONT, fontSize: 16 },
    }),
  };
}

function createDialogStyles(theme: AppTheme) {
  return StyleSheet.create({
    backdrop: { backgroundColor: theme.color.surface },
    dialogScroll: { flexGrow: 1, justifyContent: 'center', padding: theme.space.medium },
    dialog: {
      alignSelf: 'center',
      backgroundColor: theme.color.background,
      borderColor: theme.color.border,
      borderRadius: theme.radius.card,
      borderWidth: 1,
      gap: theme.space.medium,
      maxWidth: DIALOG_WIDTH,
      padding: theme.space.medium,
      width: '100%',
    },
    chosen: {
      alignItems: 'center',
      borderBottomWidth: 1,
      borderColor: theme.color.border,
      flexDirection: 'row',
      flexWrap: 'wrap',
      gap: theme.space.small,
      justifyContent: 'space-between',
      paddingBottom: theme.space.small,
    },
    field: { gap: theme.space.small },
    label: { ...theme.font.semibold, color: theme.color.text, fontSize: 16 },
    input: {
      ...theme.font.regular,
      borderColor: theme.color.muted,
      borderRadius: theme.radius.button,
      borderWidth: 2,
      color: theme.color.text,
      fontSize: 16,
      minHeight: TOUCH_TARGET,
      paddingHorizontal: theme.space.medium,
      paddingVertical: theme.space.small,
    },
    invalid: { borderColor: theme.color.error },
    checkRow: {
      alignItems: 'center',
      flexDirection: 'row',
      gap: theme.space.small,
      minHeight: TOUCH_TARGET,
    },
    disabled: { opacity: 0.5 },
    checkLabel: { flexShrink: 1 },
    checkText: { ...theme.font.regular, color: theme.color.text, flexShrink: 1, fontSize: 16 },
    box: {
      alignItems: 'center',
      borderColor: theme.color.muted,
      borderRadius: theme.radius.button,
      borderWidth: 2,
      height: BOX_SIZE,
      justifyContent: 'center',
      width: BOX_SIZE,
    },
    boxChecked: {
      backgroundColor: theme.color.accent,
      borderColor: theme.color.accentControl,
    },
    check: {
      borderBottomWidth: 3,
      borderColor: theme.color.onAccent,
      borderRightWidth: 3,
      height: 13,
      marginBottom: 3,
      transform: [{ rotate: '45deg' }],
      width: 7,
    },
  });
}
