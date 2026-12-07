import { useCallback, type RefObject } from 'react';
import { Platform } from 'react-native';

import { focusAccessibilityElement } from './native-focus.js';
import {
  createRouteFocusController,
  type RouteFocusController,
  type RouteFocusTarget,
} from './route-focus.js';

let sharedController: RouteFocusController | null | undefined;

function routeFocusController(): RouteFocusController | null {
  if (sharedController !== undefined) return sharedController;
  sharedController =
    Platform.OS === 'web' && typeof document !== 'undefined' ? createRouteFocusController() : null;
  return sharedController;
}

/**
 * Web hands the heading to the DOM route focus controller. Native has no
 * controller, so screen-reader focus moves to the heading one frame after the
 * route gains focus.
 */
export function createRouteHeadingFocusEffect(
  controller: RouteFocusController | null,
  headingRef: RefObject<object | null>,
  ready: boolean,
): (() => void) | undefined {
  if (!ready) return undefined;
  if (controller !== null) {
    return controller.enterRoute(() => headingRef.current as RouteFocusTarget | null);
  }
  const frame = requestAnimationFrame(() => {
    focusAccessibilityElement(headingRef);
  });
  return () => {
    cancelAnimationFrame(frame);
  };
}

/** Pass the result to `useFocusEffect` from `expo-router`. Set `ready` once the heading is mounted. */
export function useRouteHeadingFocus(
  headingRef: RefObject<object | null>,
  ready = true,
): () => (() => void) | undefined {
  return useCallback(
    () => createRouteHeadingFocusEffect(routeFocusController(), headingRef, ready),
    [headingRef, ready],
  );
}
