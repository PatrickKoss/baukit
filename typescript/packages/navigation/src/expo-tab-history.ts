import type { Tabs } from 'expo-router';
import { store } from 'expo-router/build/global-state/store.js';
import { getSingularId } from 'expo-router/build/useScreens.js';
import type { ComponentProps } from 'react';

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
 * Whether Back still reaches the open screen of `route` after its navigator opened `params`. A stack
 * puts the new screen on top, but overwrites its open screen when both have the same id.
 */
function keepsOpenScreen(route: Shown, params: Params): boolean {
  const open = openChild(route);
  const next = namedChild(params);
  if (open === undefined || next === undefined) {
    return contentOf(route.params) === contentOf(params);
  }
  if (idOf(open) !== idOf(next)) return route.state?.type === 'stack';
  return keepsOpenScreen(open, next.params);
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
 * `earlier` with the parameters of the screen that opening `next` overwrites in its section, so that
 * Back opens it again. `undefined` when `next` overwrites none.
 */
function nameOverwritten(earlier: TabHistory, next: TabHistory[number]): TabHistory | undefined {
  const index = earlier.map(({ key }) => key).lastIndexOf(next.key);
  const entry = earlier[index];
  if (entry === undefined) return undefined;
  const mounted = mountedRoute(next.key);
  const left = mounted?.state === undefined ? { name: next.key, params: entry.params } : mounted;
  if (keepsOpenScreen(left, next.params)) return undefined;
  const named = { ...entry, params: paramsOf(left) };
  return [...earlier.slice(0, index), named, ...earlier.slice(index + 1)];
}

/** `history` with its last screen replaced by `next`, so that each Back shows another screen. */
function replaceLast(history: TabHistory, next: TabHistory[number]): TabHistory {
  const earlier = history.slice(0, -1);
  const named = nameOverwritten(earlier, next);
  if (named !== undefined) return [...named, next];
  return earlier.at(-1)?.key === next.key ? [...earlier.slice(0, -1), next] : [...earlier, next];
}

/**
 * Makes `router.replace` between tabs replace the open screen in the tab history. Expo Router drops
 * another entry instead, so Back then opens the wrong screen or leaves the app. Two entries in a row
 * never show the same screen, and Back opens a screen with the parameters it had, also after a cold
 * start. Pass it to `Tabs` as `UNSTABLE_router`, together with `backBehavior="fullHistory"`.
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
    const named = nameOverwritten(history.slice(0, -1), opened);
    return named === undefined ? changed : { ...changed, history: [...named, opened] };
  },
});
