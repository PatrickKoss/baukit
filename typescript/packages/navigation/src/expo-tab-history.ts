import type { Tabs } from 'expo-router';
import { store } from 'expo-router/build/global-state/store.js';
import { getSingularId } from 'expo-router/build/useScreens.js';
import type { ComponentProps } from 'react';
import { Platform } from 'react-native';

type RouterOverride = NonNullable<ComponentProps<typeof Tabs>['UNSTABLE_router']>;
type TabHistory = Parameters<
  ReturnType<RouterOverride>['getStateForAction'] & object
>[0]['history'];
type Params = TabHistory[number]['params'];

interface Shown {
  readonly name: string;
  readonly key?: string | undefined;
  readonly params?: Params;
  readonly state?: ShownState | undefined;
}

interface ShownState {
  readonly type?: string | undefined;
  readonly index?: number | undefined;
  readonly routes: readonly Shown[];
}

const isParams = (value: unknown): value is object =>
  typeof value === 'object' && value !== null && !Array.isArray(value);

const inKeyOrder = (_key: string, value: unknown): unknown =>
  isParams(value)
    ? Object.fromEntries(Object.entries(value).sort(([left], [right]) => (left < right ? -1 : 1)))
    : value;

/** Expo Router builds a new object for the parameters of each action, so they compare by content. */
const contentOf = (params: Params) => JSON.stringify(params ?? {}, inKeyOrder);

const openChild = ({ state }: Shown) => state?.routes[state.index ?? state.routes.length - 1];

const idOf = ({ name, params }: Shown) => getSingularId(name, { params });

/** The nested screen that `params` name, as in `{ screen: 'index', params: {} }`. */
function namedChild(params: Params): Shown | undefined {
  if (params === undefined || !('screen' in params) || typeof params.screen !== 'string') {
    return undefined;
  }
  const nested = 'params' in params && isParams(params.params) ? params.params : undefined;
  return { name: params.screen, params: nested };
}

/**
 * What opening `params` does to the open screen of `route`. A stack puts the new screen above it, but
 * overwrites it when both have the same id.
 */
function effectOn(route: Shown, params: Params): 'none' | 'covers' | 'overwrites' {
  const open = openChild(route);
  const next = namedChild(params);
  if (open === undefined || next === undefined) {
    return contentOf(route.params) === contentOf(params) ? 'none' : 'overwrites';
  }
  if (idOf(open) !== idOf(next)) return route.state?.type === 'stack' ? 'covers' : 'overwrites';
  return effectOn(open, next.params);
}

/** The parameters that open `route` as it is now. After a cold start only its navigator knows them. */
function paramsOf(route: Shown): Params {
  const open = openChild(route);
  if (open === undefined) return route.params;
  return { ...route.params, screen: open.name, params: paramsOf(open) };
}

function findRoute(state: ShownState | undefined, key: string): Shown | undefined {
  for (const route of state?.routes ?? []) {
    const found = route.key === key ? route : findRoute(route.state, key);
    if (found !== undefined) return found;
  }
  return undefined;
}

/** The route with the state of its mounted navigators, which the state of `Tabs` can lack. */
const mountedRoute = (key: string) =>
  store.navigationRef.isReady() ? findRoute(store.navigationRef.getRootState(), key) : undefined;

/**
 * The effect of opening `next` on the screen its section showed last, and `earlier` with the
 * parameters of that screen when `next` overwrites it, so that Back opens it again.
 */
function openAfter(earlier: TabHistory, next: TabHistory[number]) {
  const index = earlier.map(({ key }) => key).lastIndexOf(next.key);
  const entry = earlier[index];
  if (entry === undefined) return { effect: 'none', earlier } as const;
  const mounted = mountedRoute(next.key);
  const left = mounted?.state === undefined ? { name: next.key, params: entry.params } : mounted;
  const effect = effectOn(left, next.params);
  if (effect !== 'overwrites') return { effect, earlier };
  const named = { ...entry, params: paramsOf(left) };
  return { effect, earlier: [...earlier.slice(0, index), named, ...earlier.slice(index + 1)] };
}

/**
 * `history` with its last screen replaced by `next`, so that each Back shows another screen. A stack
 * that keeps the screen before goes back to it by itself. On the web that screen keeps its entry,
 * because Expo Router removes a browser entry for each entry that the tab history loses.
 */
function replaceLast(history: TabHistory, next: TabHistory[number]): TabHistory {
  const { effect, earlier } = openAfter(history.slice(0, -1), next);
  const reached = effect === 'none' || (effect === 'covers' && Platform.OS !== 'web');
  const repeats = reached && earlier.at(-1)?.key === next.key;
  return [...(repeats ? earlier.slice(0, -1) : earlier), next];
}

/**
 * Makes `router.replace` between tabs replace the open screen in the tab history. Expo Router drops
 * another entry instead, so Back then opens the wrong screen or leaves the app. Back always shows
 * another screen, with the parameters it had, also after a cold start. Pass it to `Tabs` as
 * `UNSTABLE_router`, together with `backBehavior="fullHistory"`.
 */
export const fullTabHistory: RouterOverride = (original) => ({
  getStateForAction(state, action, options) {
    const isReplace = action.type === 'REPLACE';
    const jump = isReplace ? { ...action, type: 'JUMP_TO' as const } : action;
    const changed = original.getStateForAction(state, jump, options);
    const history = changed?.history;
    const opened = history?.at(-1);
    if (changed === null || history === undefined || opened === undefined) return changed;
    if (isReplace) return { ...changed, history: replaceLast(state.history, opened) };
    if (history.length <= state.history.length) return changed;
    const { earlier } = openAfter(history.slice(0, -1), opened);
    return { ...changed, history: [...earlier, opened] };
  },
});
