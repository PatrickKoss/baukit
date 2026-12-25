import { useId, type ReactElement } from 'react';
import { Platform, StyleSheet, Text } from 'react-native';

export interface SpokenHint {
  /** Spread these on the element, beside its `accessibilityHint`. Empty on Android and iOS. */
  readonly described: { readonly 'aria-describedby'?: string };
  /** Render this next to the element. */
  readonly hintText: ReactElement | null;
}

/**
 * Reads an `accessibilityHint` to a screen reader in a browser. `react-native-web` drops that
 * property, so on the web the hint is also a hidden text that `aria-describedby` names.
 */
export function useSpokenHint(hint: string): SpokenHint {
  const id = useId();
  if (Platform.OS !== 'web') return { described: {}, hintText: null };
  return {
    described: { 'aria-describedby': id },
    hintText: (
      <Text id={id} style={styles.hidden}>
        {hint}
      </Text>
    ),
  };
}

const styles = StyleSheet.create({ hidden: { display: 'none' } });
