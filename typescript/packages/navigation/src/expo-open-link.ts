import { useRouter, type Href } from 'expo-router';
import { findDivergentState } from 'expo-router/build/global-state/stateUtils.js';
import { store } from 'expo-router/build/global-state/store.js';
import { useCallback } from 'react';
import { Platform } from 'react-native';

type NavigatorState = ReturnType<typeof store.navigationRef.getRootState>;

interface LinkedState {
  readonly routes: readonly LinkedRoute[];
}

interface LinkedRoute {
  readonly name: string;
  readonly params?: object | undefined;
  readonly state?: LinkedState | undefined;
}

/** Whether a section layout names an `initialRouteName`, which the linked state has below the page. */
function hasStartPage(linked: LinkedState | undefined): boolean {
  if (linked === undefined) return false;
  return linked.routes.length > 1 || hasStartPage(linked.routes.at(-1)?.state);
}

/**
 * The routes of a stack with the page of `linked` in place of its open screen, or `undefined` when a
 * route guard hides one of them.
 */
function stackRoutes(
  { index, routeNames, routes }: NavigatorState,
  linked: LinkedState,
): readonly object[] | undefined {
  if (linked.routes.some(({ name }) => !routeNames.includes(name))) return undefined;

  const page = linked.routes.slice(-1);
  if (index > 0) return [...routes.slice(0, index), ...page];
  const isStartPage = linked.routes.length > 1 && routes[0]?.name === linked.routes[0]?.name;
  return isStartPage ? [...routes.slice(0, 1), ...page] : linked.routes;
}

/** The state of `navigator` after it opened `linked`, or `undefined` when it cannot. */
function withLinked(navigator: NavigatorState, linked: LinkedState): object | undefined {
  if (navigator.type === 'stack') {
    const routes = stackRoutes(navigator, linked);
    return routes && { ...navigator, index: routes.length - 1, routes };
  }
  const section = linked.routes.at(-1);
  const index = navigator.routes.findIndex(({ name }) => name === section?.name);
  const tab = navigator.routes[index];
  if (navigator.type !== 'tab' || tab === undefined || tab.state !== undefined) return undefined;
  const { key } = tab;
  const opened = { ...tab, params: section?.params, state: section?.state };
  return {
    ...navigator,
    index,
    routes: navigator.routes.map((route) => (route === tab ? opened : route)),
    history: [
      ...(navigator.history ?? []).slice(0, -1),
      { type: 'route', key, params: opened.params },
    ],
  };
}

function openAboveStartPage(link: Href): boolean {
  if (store.linking === undefined || !store.navigationRef.isReady()) return false;
  const linked = store.getStateForHref(link);
  if (linked === undefined) return false;
  const { actionState, navigationState } = findDivergentState(
    linked,
    store.navigationRef.getRootState(),
  );
  if (!hasStartPage(actionState)) return false;
  const payload = withLinked(navigationState, actionState);
  if (payload === undefined) return false;
  store.navigationRef.dispatch({ type: 'RESET', target: navigationState.key, payload });
  return true;
}

/**
 * Returns a function that replaces the open screen with the page of a link, as if the link had
 * started the app. In a section whose layout names its `initialRouteName`, Back then shows the start
 * page of the section. `router.replace` opens the page alone, so Back on Android closes the app. Its
 * option `withAnchor` adds a parameter `initial` to the address, and tabs that mount after the link
 * add their first tab to the history. Use the function for a link that the app opens itself, such as
 * after a sign-in. In a browser it is `router.replace`.
 */
export function useOpenLink(): (link: Href) => void {
  const router = useRouter();
  return useCallback(
    (link) => {
      if (Platform.OS === 'web' || !openAboveStartPage(link)) router.replace(link);
    },
    [router],
  );
}
