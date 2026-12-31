import { useNavigationContainerRef } from 'expo-router';
import { useExpoRouterStore } from 'expo-router/build/global-state/storeContext.js';
import { useEffect, useRef } from 'react';
import { Platform } from 'react-native';

type Store = ReturnType<typeof useExpoRouterStore>;
type Container = ReturnType<typeof useNavigationContainerRef>;
type MountedState = ReturnType<Container['getRootState']>;
type LinkedState = NonNullable<ReturnType<Store['getStateForHref']>>;
type MountedContainer = NonNullable<Container['current']>;
type ResetState = Parameters<MountedContainer['resetRoot']>[0];

/** Whether every navigator on the way to the screen of `linked` has mounted. */
function hasMounted(state: MountedState | LinkedState, linked: LinkedState): boolean {
  if (state.stale !== false) return false;
  const route = state.routes[state.index];
  const target = linked.routes[linked.index ?? linked.routes.length - 1];
  if (route === undefined || route.name !== target?.name) return false;
  if (target.state === undefined) return route.state === undefined;
  return route.state !== undefined && hasMounted(route.state, target.state);
}

function pathOf(href: string): string {
  return new URL(href, window.location.href).pathname.replace(/\/+$/, '');
}

/** The mounted state, or `undefined` while it does not yet show the page in the address bar. */
function mountedState(container: Container, store: Store): MountedState | undefined {
  if (!container.isReady() || store.linking === undefined) return undefined;
  const { pathname, search } = window.location;
  const linked = store.getStateForHref(`${pathname.replace(/(?<=.)\/+$/, '')}${search}`);
  const state = container.getRootState();
  if (linked === undefined || !hasMounted(state, linked)) return undefined;
  const { getPathFromState, config } = store.linking;
  return pathOf(getPathFromState(state, config)) === pathOf(pathname) ? state : undefined;
}

function withRootRoute(state: ResetState, mounted: MountedState): ResetState {
  if (state === undefined || state.stale === false) return state;
  const root = mounted.routes[mounted.index];
  const routes = state.routes.map((route) =>
    route.key === undefined && route.name === root?.name ? { ...route, key: root.key } : route,
  );
  return { ...state, routes };
}

/**
 * Expo Router forgets its history entries on a reload. For browser Back to an earlier entry it builds
 * a state from the address, without the key of the root route, and React then mounts a second app.
 */
function keepRootLayout(container: MountedContainer): () => void {
  const original = container.resetRoot.bind(container);
  container.resetRoot = (state) => {
    original(withRootRoute(state, container.getRootState()));
  };
  return () => {
    container.resetRoot = original;
  };
}

/**
 * Makes browser Back return to the first page of a visit as the user left it. Expo Router saves that
 * page before its navigators mount. Back then builds new screens, and their input and scroll position
 * are gone. After a reload, Back and Forward to an earlier entry keep the root layout mounted. Expo
 * Router alone starts the whole app a second time there. Call the hook once in the root layout. It does
 * nothing on Android and iOS.
 */
export function useWebHistorySnapshot(): void {
  const container = useNavigationContainerRef();
  const store = useExpoRouterStore();
  const saved = useRef(false);
  useEffect(
    () =>
      Platform.OS === 'web' && container.current !== null
        ? keepRootLayout(container.current)
        : undefined,
    [container],
  );
  useEffect(() => {
    if (Platform.OS !== 'web' || saved.current) return undefined;
    const subscriptions: (() => void)[] = [];
    const stop = () => {
      for (const unsubscribe of subscriptions.splice(0)) unsubscribe();
    };
    const save = () => {
      const state = saved.current ? undefined : mountedState(container, store);
      if (state === undefined) return;
      saved.current = true;
      stop();
      container.resetRoot({ ...state });
    };
    const saveAfterAddressUpdate = () => {
      queueMicrotask(save);
    };
    subscriptions.push(
      container.addListener('state', saveAfterAddressUpdate),
      container.addListener('ready', saveAfterAddressUpdate),
    );
    saveAfterAddressUpdate();
    return stop;
  }, [container, store]);
}
