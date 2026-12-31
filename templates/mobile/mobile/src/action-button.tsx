import type { ReactElement, RefObject } from 'react';
import { Pressable, StyleSheet, Text, type View } from 'react-native';

import { useTheme, type AppTheme } from './theme';
import { TOUCH_TARGET } from './touch-target';

export interface ActionButtonProps {
  readonly buttonRef?: RefObject<View | null>;
  readonly disabled?: boolean;
  readonly label: string;
  readonly onPress: () => void;
  readonly secondary?: boolean;
  /** For a screen reader, when `label` alone does not tell what the button acts on. */
  readonly spoken?: { readonly label: string; readonly hint: string };
}

export function ActionButton({
  buttonRef,
  disabled = false,
  label,
  onPress,
  secondary = false,
  spoken,
}: ActionButtonProps): ReactElement {
  const { theme } = useTheme();
  const styles = createStyles(theme);
  return (
    <Pressable
      accessibilityHint={spoken?.hint}
      accessibilityLabel={spoken?.label}
      accessibilityRole="button"
      disabled={disabled}
      onPress={onPress}
      ref={buttonRef}
      style={[
        styles.button,
        secondary ? styles.buttonSecondary : undefined,
        disabled ? styles.buttonDisabled : undefined,
      ]}
    >
      <Text style={[styles.buttonText, secondary ? styles.buttonTextSecondary : undefined]}>
        {label}
      </Text>
    </Pressable>
  );
}

function createStyles(theme: AppTheme) {
  return StyleSheet.create({
    button: {
      justifyContent: 'center',
      minHeight: TOUCH_TARGET,
      paddingHorizontal: theme.space.medium,
      paddingVertical: theme.space.small,
      backgroundColor: theme.color.accent,
      borderColor: theme.color.accentControl,
      borderWidth: 1,
      borderRadius: theme.radius.button,
    },
    buttonDisabled: { opacity: 0.5 },
    buttonSecondary: {
      backgroundColor: theme.color.surface,
      borderColor: theme.color.secondaryControl,
    },
    buttonText: { ...theme.font.bold, color: theme.color.onAccent },
    buttonTextSecondary: { color: theme.color.text },
  });
}
