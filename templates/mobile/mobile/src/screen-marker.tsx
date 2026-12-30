import { type ReactElement, useEffect, useReducer } from 'react';
import { useNavigationContainerRef, usePathname } from 'expo-router';
import { Platform, StyleSheet, View } from 'react-native';

/**
 * Names the open route to Maestro. It covers the screen without taking touches: Maestro on Android does not list a
 * 1-point marker in the corner, nor a view with zero opacity. Maestro also matches an `id` against the text after the
 * last `/`, so the id ends in `>` to keep `id: sign-in` from selecting the marker of the `/sign-in` route.
 * In a browser it has no size, because axe measures no contrast of text below another element.
 *
 * Expo Router learns the route of an Android link that started the app only when its screen renders, and does not
 * update `usePathname` then (`setFocusedState` in
 * https://github.com/expo/expo/blob/main/packages/expo-router/src/useScreens.tsx). The marker renders again when the
 * open screen reports its options, so it names that route also when the screen showed after a loading screen.
 */
export function ScreenMarker(): ReactElement {
  useRenderWithOpenScreen();
  const size = Platform.OS === 'web' ? undefined : styles.cover;
  return (
    <View collapsable={false} style={[styles.marker, size]} testID={`screen<${usePathname()}>`} />
  );
}

function useRenderWithOpenScreen(): void {
  const navigation = useNavigationContainerRef();
  const [, render] = useReducer((renders: number) => renders + 1, 0);
  useEffect(() => navigation.addListener('options', render), [navigation]);
}

const styles = StyleSheet.create({
  marker: { position: 'absolute', pointerEvents: 'none' },
  cover: StyleSheet.absoluteFill,
});
