import type { ReactElement } from 'react';
import { Pressable, StyleSheet, Text } from 'react-native';
import { Link, type Href } from 'expo-router';

import { useTheme, type AppTheme } from './theme';
import { TOUCH_TARGET } from './touch-target';

export interface TextLinkProps {
  /** For a page where something is deleted. */
  readonly danger?: boolean;
  readonly href: Href;
  readonly label: string;
}

/** A link on a line of its own. */
export function TextLink({ danger = false, href, label }: TextLinkProps): ReactElement {
  const { theme } = useTheme();
  const styles = createStyles(theme);
  return (
    <Link asChild href={href}>
      <Pressable accessibilityRole="link" style={styles.link}>
        <Text style={danger ? styles.danger : styles.text}>{label}</Text>
      </Pressable>
    </Link>
  );
}

function createStyles(theme: AppTheme) {
  return StyleSheet.create({
    link: {
      justifyContent: 'center',
      minHeight: TOUCH_TARGET,
      paddingVertical: theme.space.small,
    },
    text: { ...theme.font.regular, color: theme.color.accentText },
    danger: { ...theme.font.regular, color: theme.color.error },
  });
}
