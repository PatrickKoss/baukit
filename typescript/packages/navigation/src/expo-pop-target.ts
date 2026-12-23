import type { Href } from 'expo-router';
import { findDivergentState } from 'expo-router/build/global-state/stateUtils.js';
import { store } from 'expo-router/build/global-state/store.js';

interface NavigatorState {
  readonly routeNames?: readonly string[];
  readonly routes: readonly { readonly name: string; readonly state?: NavigatorState }[];
}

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

/**
 * Whether a navigator on the way to `destination` has no such screen now, because a closed
 * `Stack.Protected` or `Tabs.Protected` hides it. A navigator that is not mounted yet has no list of
 * its screens, so what a guard inside it hides stays unknown and counts as open.
 */
function isHidden(destination: Href): boolean {
  if (store.linking === undefined || !store.navigationRef.isReady()) return false;
  let target = store.getStateForHref(destination)?.routes.at(-1);
  let navigator: NavigatorState | undefined = store.navigationRef.getRootState();
  while (target !== undefined && navigator?.routeNames !== undefined) {
    const { name } = target;
    if (!navigator.routeNames.includes(name)) return true;
    navigator = navigator.routes.filter((route) => route.name === name).at(-1)?.state;
    target = target.state?.routes.at(-1);
  }
  return false;
}

/**
 * Fails in a development build when a route guard hides `destination`. Expo Router ignores the action
 * for such a screen without a message, so the button would only look dead.
 */
export function assertNotHidden(hook: string, destination: Href): void {
  if (process.env.NODE_ENV === 'production' || !isHidden(destination)) return;
  throw new Error(
    `${hook}: a route guard hides ${JSON.stringify(destination)} now, so the button does nothing. ` +
      "Pass a destination that is open in this state, such as signedIn ? '/' : '/sign-in'.",
  );
}
