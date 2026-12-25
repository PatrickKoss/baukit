import { useRouter, type Href } from 'expo-router';
import { findDivergentState } from 'expo-router/build/global-state/stateUtils.js';
import { store } from 'expo-router/build/global-state/store.js';
import { useCallback } from 'react';
import { Platform } from 'react-native';

import { recordOf } from './expo-page-of-one-record.js';

type NavigatorState = ReturnType<typeof store.navigationRef.getRootState>;
type NavigatorRoute = NavigatorState['routes'][number];

interface OpenedRoute {
  readonly key: string;
  readonly params?: object | undefined;
  readonly state?: object | undefined;
}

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

/** `navigator` with `opened` in place of the tab of the same name, and `before` in the history below it. */
function withOpenTab(
  navigator: NavigatorState,
  opened: OpenedRoute,
  before: NonNullable<NavigatorState['history']>,
): object {
  const { key, params } = opened;
  return {
    ...navigator,
    index: navigator.routes.findIndex((route) => route.key === key),
    routes: navigator.routes.map((route) => (route.key === key ? opened : route)),
    history: [...before, { type: 'route', key, params }],
  };
}

/** The state of `navigator` after it opened `linked`, or `undefined` when it cannot. */
function withLinked(navigator: NavigatorState, linked: LinkedState): object | undefined {
  if (navigator.type === 'stack') {
    const routes = stackRoutes(navigator, linked);
    return routes && { ...navigator, index: routes.length - 1, routes };
  }
  const section = linked.routes.at(-1);
  const tab = navigator.routes.find(({ name }) => name === section?.name);
  if (navigator.type !== 'tab' || tab === undefined || tab.state !== undefined) return undefined;
  const opened = { ...tab, params: section?.params, state: section?.state };
  return withOpenTab(navigator, opened, (navigator.history ?? []).slice(0, -1));
}

/**
 * The state of a navigator that is already there, with the screens that a start with the link opens.
 * Tabs keep their other sections, and a stack keeps its start page.
 */
function asStarted(state: NavigatorRoute['state'], linked: LinkedState): object {
  const page = linked.routes.at(-1);
  if (state?.stale !== false || page === undefined) return linked;
  if (state.type === 'tab') {
    const tab = state.routes.find(({ name }) => name === page.name);
    return tab === undefined ? linked : withOpenTab(state, openedRoute(tab, page), []);
  }
  const [start] = state.routes;
  const isStartPage = linked.routes.length > 1 && start?.name === linked.routes[0]?.name;
  return state.type === 'stack' && isStartPage ? { routes: [start, page] } : linked;
}

function openedRoute(route: NavigatorRoute, linked: LinkedRoute): OpenedRoute {
  const state = linked.state && asStarted(route.state, linked.state);
  return { ...route, params: linked.params, state };
}

/** The state of a stack that opens the link in a navigator below its open page, which closes. */
function withPagesClosed(navigator: NavigatorState, linked: LinkedState): object | undefined {
  const page = linked.routes.at(-1);
  if (navigator.type !== 'stack' || page?.state === undefined) return undefined;
  const below = navigator.routes.slice(0, navigator.index);
  const route = below
    .filter((candidate) => candidate.name === page.name && recordOf(candidate) === recordOf(page))
    .at(-1);
  if (route === undefined) return undefined;
  const index = below.indexOf(route);
  return { ...navigator, index, routes: [...below.slice(0, index), openedRoute(route, page)] };
}

function openLikeStart(link: Href): boolean {
  if (store.linking === undefined || !store.navigationRef.isReady()) return false;
  const linked = store.getStateForHref(link);
  if (linked === undefined) return false;
  const { actionState, navigationState } = findDivergentState(
    linked,
    store.navigationRef.getRootState(),
  );
  const payload =
    withPagesClosed(navigationState, actionState) ??
    (hasStartPage(actionState) ? withLinked(navigationState, actionState) : undefined);
  if (payload === undefined) return false;
  store.navigationRef.dispatch({ type: 'RESET', target: navigationState.key, payload });
  return true;
}

/**
 * Returns a function that replaces the open screen with the page of a link, as if the link had
 * started the app. In a section whose layout names its `initialRouteName`, Back then shows the start
 * page of the section. When pages lie above the tabs that the link leads into, they close, and the
 * other tabs keep their state.
 *
 * `router.replace` opens the page alone, so Back on Android closes the app, or in a second tab
 * navigator above the first one. Its option `withAnchor` adds a parameter `initial` to the address,
 * and tabs that mount after the link add their first tab to the history. Use the function for a link
 * that the app opens itself, such as after a sign-in. In a browser it is `router.replace`.
 */
export function useOpenLink(): (link: Href) => void {
  const router = useRouter();
  return useCallback(
    (link) => {
      if (Platform.OS === 'web' || !openLikeStart(link)) router.replace(link);
    },
    [router],
  );
}
