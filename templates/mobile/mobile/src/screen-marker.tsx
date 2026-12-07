import type { ReactElement } from 'react';
import { usePathname } from 'expo-router';
import { StyleSheet, View } from 'react-native';

/**
 * Names the open route to Maestro. It covers the screen without taking touches: Maestro on Android does not list a
 * 1-point marker in the corner, nor a view with zero opacity. Maestro also matches an `id` against the text after the
 * last `/`, so the id ends in `>` to keep `id: sign-in` from selecting the marker of the `/sign-in` route.
 */
export function ScreenMarker(): ReactElement {
  return <View collapsable={false} style={styles.marker} testID={`screen<${usePathname()}>`} />;
}

const styles = StyleSheet.create({
  marker: { ...StyleSheet.absoluteFill, pointerEvents: 'none' },
});
