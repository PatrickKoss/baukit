import type { Href } from 'expo-router';
import { findDivergentState } from 'expo-router/build/global-state/stateUtils.js';
import { store } from 'expo-router/build/global-state/store.js';

/**
 * Whether the navigator to which Expo Router sends `router.dismissTo(destination)` ignores it. Only a
 * stack handles that action. The target is the innermost navigator that the open screen and
 * `destination` share, so a stack further out says nothing: `router.canDismiss()` counts it too.
 */
export function ignoresDismissTo(destination: Href): boolean {
  if (store.linking === undefined || !store.navigationRef.isReady()) return false;
  const linked = store.getStateForHref(destination);
  if (linked === undefined) return false;
  const { navigationState } = findDivergentState(linked, store.navigationRef.getRootState());
  return navigationState.type !== 'stack';
}
