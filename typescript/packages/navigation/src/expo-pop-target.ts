import type { Href } from 'expo-router';
import { findDivergentState } from 'expo-router/build/global-state/stateUtils.js';
import { store } from 'expo-router/build/global-state/store.js';
import { useCallback, useDeferredValue, useEffect, useState } from 'react';

interface NavigatorState {
  readonly routeNames?: readonly string[];
  readonly index?: number;
  readonly routes: readonly {
    readonly key?: string;
    readonly name: string;
    readonly state?: NavigatorState;
  }[];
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

function openPage(): string | undefined {
  if (store.linking === undefined || !store.navigationRef.isReady()) return undefined;
  let navigator: NavigatorState | undefined = store.navigationRef.getRootState();
  let key: string | undefined;
  while (navigator !== undefined) {
    const route: NavigatorState['routes'][number] | undefined =
      navigator.routes[navigator.index ?? navigator.routes.length - 1];
    key = route?.key;
    navigator = route?.state;
  }
  return key;
}

/**
 * Returns a check for the destination of a press. The page fails in a development build when a route
 * guard hides that destination. Expo Router ignores the action for such a screen without a message,
 * so the button would only look dead. The navigators take over a changed guard in the effects of the
 * render that follows the press, so the check belongs to the deferred render after it. A press that
 * signs in has opened its destination by then. A press that opened another page is not dead.
 */
export function useHiddenTargetReport(hook: string): (destination: Href) => void {
  const [pressed, setPressed] = useState<{
    readonly destination: Href;
    readonly page: string | undefined;
  }>();
  const settled = useDeferredValue(pressed);
  useEffect(() => {
    if (settled === undefined || openPage() !== settled.page || !isHidden(settled.destination))
      return;
    throw new Error(
      `${hook}: a route guard hides ${JSON.stringify(settled.destination)} now, so the button does nothing. ` +
        "Pass a destination that is open in this state, such as signedIn ? '/' : '/sign-in'.",
    );
  }, [hook, settled]);
  return useCallback((destination) => {
    if (process.env.NODE_ENV !== 'production') setPressed({ destination, page: openPage() });
  }, []);
}
