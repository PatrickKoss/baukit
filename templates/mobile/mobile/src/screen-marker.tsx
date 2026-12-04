import type { ReactElement } from 'react';
import { usePathname } from 'expo-router';
import { StyleSheet, View } from 'react-native';

/** Names the open route to Maestro. Android leaves out views without size or with zero opacity. */
export function ScreenMarker(): ReactElement {
  return <View collapsable={false} style={styles.marker} testID={`screen:${usePathname()}`} />;
}

const styles = StyleSheet.create({
  marker: { position: 'absolute', width: 1, height: 1, pointerEvents: 'none' },
});
