import type { Tabs } from 'expo-router';
import { store } from 'expo-router/build/global-state/store.js';
import type { ComponentProps } from 'react';

type RouterOverride = NonNullable<ComponentProps<typeof Tabs>['UNSTABLE_router']>;
type GetStateForAction = NonNullable<ReturnType<RouterOverride>['getStateForAction']>;
type TabState = Parameters<GetStateForAction>[0];
type GetRehydratedState = NonNullable<ReturnType<RouterOverride>['getRehydratedState']>;
type StoredState = Parameters<GetRehydratedState>[0];
type StoredRoute = StoredState['routes'][number];
type Params = TabState['history'][number]['params'];

type NavigatorState = ReturnType<typeof store.navigationRef.getRootState>;
type NestedState = NavigatorState['routes'][number]['state'];

interface Shown {
  readonly name: string;
  readonly key?: string;
  readonly params?: Params;
}

/** An entry of the tab history, with what `Tabs` cannot read from it later. */
type Visit = TabState['history'][number] & {
  /** The open screen of each nested navigator when the user left the section, from the outside in. */
  readonly left?: readonly Shown[];
  /** The entry before, while it shows the same screen as this one. */
  readonly merged?: Visit;
  /** How many equal entries this one stands for. */
  readonly times?: number;
};

const OPENING = new Set(['JUMP_TO', 'NAVIGATE', 'NAVIGATE_DEPRECATED', 'REPLACE']);
const CHANGING = new Set(['SET_PARAMS', 'REPLACE_PARAMS']);

const isParams = (value: unknown): value is object =>
  typeof value === 'object' && value !== null && !Array.isArray(value);

function isPlain(value: unknown): value is object {
  if (!isParams(value)) return false;
  const prototype: unknown = Object.getPrototypeOf(value);
  return prototype === Object.prototype || prototype === null;
}

function isSameValue(left: unknown, right: unknown): boolean {
  if (Array.isArray(left) && Array.isArray(right)) {
    return left.length === right.length && left.every((item, at) => isSameValue(item, right[at]));
  }
  if (!isPlain(left) || !isPlain(right)) return Object.is(left, right);
  const before = new Map<string, unknown>(Object.entries(left));
  const after = new Map<string, unknown>(Object.entries(right));
  return [...new Set([...before.keys(), ...after.keys()])].every((name) =>
    isSameValue(before.get(name), after.get(name)),
  );
}

/** Expo Router builds a new object for the parameters of each action, so they compare by content. */
const isSame = (left: Params, right: Params) => isSameValue(left ?? {}, right ?? {});

const isMounted = (state: NestedState): state is NavigatorState => state?.stale === false;

function findNested(state: NestedState, key: string): NestedState {
  if (!isMounted(state)) return undefined;
  const route = state.routes.find((candidate) => candidate.key === key);
  if (route !== undefined) return route.state;
  return state.routes.map((candidate) => findNested(candidate.state, key)).find(isMounted);
}

/** The state of the navigator inside a section, which the state of `Tabs` lacks after a cold start. */
function nestedState(key: string): NavigatorState | undefined {
  if (!store.navigationRef.isReady()) return undefined;
  const nested = findNested(store.navigationRef.getRootState(), key);
  return isMounted(nested) ? nested : undefined;
}

function openScreens(state: NestedState): readonly Shown[] {
  const open = isMounted(state) ? state.routes[state.index] : undefined;
  if (open === undefined) return [];
  return [{ key: open.key, name: open.name, params: open.params }, ...openScreens(open.state)];
}

const nestedParams = (params: Params): Params =>
  params !== undefined && 'params' in params && isParams(params.params) ? params.params : undefined;

/** The nested screens that `params` name, as in `{ screen: 'index', params: {} }`. */
function namedScreens(params: Params): readonly Shown[] {
  if (params === undefined || !('screen' in params) || typeof params.screen !== 'string') return [];
  const nested = nestedParams(params);
  return [{ name: params.screen, params: nested }, ...namedScreens(nested)];
}

/** Whether `next` shows the screen that `before`, the entry before it, showed last. */
function showsSame(before: Visit, next: Visit): boolean {
  if (before.key !== next.key) return false;
  if (before.left === undefined || before.left.length === 0) {
    return isSame(before.params, next.params);
  }
  const named = namedScreens(next.params);
  if (named.length === 0) return true;
  return (
    named.length === before.left.length &&
    named.every(({ name }, at) => name === before.left?.[at]?.name) &&
    isSame(named.at(-1)?.params, before.left.at(-1)?.params)
  );
}

/** Whether the user left the section on the same screens with the same parameters both times. */
function wasLeftSame(earlier: Visit, later: Visit): boolean {
  const before = earlier.left ?? [];
  const after = later.left ?? [];
  if (earlier.key !== later.key || before.length !== after.length) return false;
  if (before.length === 0) return isSame(earlier.params, later.params);
  return before.every(
    ({ key, params }, at) => key === after[at]?.key && isSame(params, after[at]?.params),
  );
}

/** `next` merged with the entry before it, which counts an equal entry of its own instead of keeping it. */
function merge(before: Visit, next: Visit): Visit {
  const { merged: earlier, ...single } = before;
  if (earlier === undefined || !wasLeftSame(earlier, before)) return { ...next, merged: before };
  const { merged, times = 1 } = earlier;
  const counted = { ...single, times: times + 1 };
  return { ...next, merged: merged === undefined ? counted : { ...counted, merged } };
}

/** The entry that `merge` put into `merged`, with the equal entries it counts behind it again. */
function restore({ times = 1, ...visit }: Visit): Visit {
  if (times === 1) return visit;
  return { ...visit, merged: times === 2 ? visit : { ...visit, times: times - 1 } };
}

/** `history` with `next` in place of its last entry. Neighbours with the same screen become one. */
function changeLast(history: readonly Visit[], { key, type, params }: Visit): Visit[] {
  const next: Visit = { key, type, params };
  const merged = history.at(-1)?.merged;
  const earlier = [...history.slice(0, -1), ...(merged === undefined ? [] : [restore(merged)])];
  const before = earlier.at(-1);
  if (before === undefined || !showsSame(before, next)) return [...earlier, next];
  return [...earlier.slice(0, -1), merge(before, next)];
}

function addLast(history: readonly Visit[], next: Visit): Visit[] {
  const last = history.at(-1);
  if (last === undefined) return [next];
  return [...history.slice(0, -1), { ...last, left: openScreens(nestedState(last.key)) }, next];
}

/**
 * `state` with the parameters its open screen had in `left`, or `undefined` when it has them still or
 * another screen is open. A stack overwrites its open screen when the user opens it with others.
 */
function withParamsOf(
  state: NestedState,
  [screen, ...inner]: readonly Shown[],
): NavigatorState | undefined {
  const open = isMounted(state) ? state.routes[state.index] : undefined;
  if (!isMounted(state) || open === undefined || open.key !== screen?.key) return undefined;
  const nested = withParamsOf(open.state, inner);
  const isChanged = inner.length === 0 ? !isSame(open.params, screen.params) : nested !== undefined;
  if (!isChanged) return undefined;
  const route =
    nested === undefined ? { ...open, params: screen.params } : { ...open, state: nested };
  return { ...state, routes: state.routes.map((other) => (other === open ? route : other)) };
}

/** `state` as Back finds it for `visit`, or `undefined` when `visit` shows the open screen again. */
function stateFor(state: TabState, visit: Visit, last: Visit): TabState | undefined {
  const nested = nestedState(visit.key);
  const restored = withParamsOf(nested, visit.left ?? []);
  if (restored !== undefined) {
    const routes = state.routes.map((route) =>
      route.key === visit.key ? { ...route, state: restored } : route,
    );
    return { ...state, routes };
  }
  const isOther = nested === undefined && !isSame(visit.params, last.params);
  return visit.key !== last.key || isOther ? state : undefined;
}

/** The state from which Back opens the last entry that shows another screen than the open one. */
function beforeBack(state: TabState): TabState | undefined {
  const history: readonly Visit[] = state.history;
  const last = history.at(-1);
  if (last === undefined) return undefined;
  for (let at = history.length - 1; at >= 0; at -= 1) {
    let visit = at === history.length - 1 ? last.merged : history[at];
    for (; visit !== undefined; visit = visit.merged) {
      const from = stateFor(state, visit, last);
      if (from !== undefined)
        return { ...from, history: [...history.slice(0, at), restore(visit), last] };
    }
  }
  return undefined;
}

const screenOf = (params: Params): string | undefined => namedScreens(params)[0]?.name;

/** Whether `params` name the path of a link, which Expo Router puts beside its innermost screen. */
function namesPath(params: Params): boolean {
  if (screenOf(params) === undefined) return false;
  return (params !== undefined && 'path' in params) || namesPath(nestedParams(params));
}

/** A link that waits for tabs, with the state in which the app had started, if there is one. */
interface WaitingLink {
  readonly start: NestedState;
}

/**
 * Finds `page` in the parameters of a route and of the screens that they name. Navigators that open
 * together with the tabs have no routes yet, so only the parameters lead to the page.
 */
function waitingIn(params: Params, state: NestedState, page: StoredRoute): WaitingLink | undefined {
  const screen = screenOf(params);
  if (screen === undefined) return undefined;
  const inner = nestedParams(params);
  if (screen === page.name && isSame(inner, page.params)) {
    return state !== undefined || namesPath(params) ? { start: state } : undefined;
  }
  const next = state?.routes.find(({ name }) => name === screen);
  return waitingIn(inner, next?.state, page);
}

function findWaiting(routes: StoredState['routes'], page: StoredRoute): WaitingLink | undefined {
  for (const route of routes) {
    const found =
      waitingIn(route.params, route.state, page) ?? findWaiting(route.state?.routes ?? [], page);
    if (found !== undefined) return found;
  }
  return undefined;
}

/**
 * The link that opens `opened`, when it arrived before the tabs were there. It then waits in the
 * parameters of a route. Expo Router keeps the state of the start beside them, or they name the path
 * of the link. `router.replace` does neither.
 */
function waitingLink(opened: StoredState): WaitingLink | undefined {
  const [page] = opened.routes;
  if (opened.stale === false || page === undefined || opened.routes.length > 1) return undefined;
  if (!store.navigationRef.isReady()) return undefined;
  const link = findWaiting(store.navigationRef.getState().routes, page);
  return link?.start === opened ? undefined : link;
}

/**
 * Makes `router.replace` between tabs replace the open screen in the tab history. Expo Router drops
 * another entry instead, so Back then opens the wrong screen or leaves the app. Back skips an entry
 * that shows the open screen. A link that arrives before the tabs are there, such as behind a loading
 * page, opens above the start screen, so Back does not leave the app. Pass it to `Tabs` as
 * `UNSTABLE_router`, together with `backBehavior="fullHistory"`.
 */
export const fullTabHistory: RouterOverride = (original) => ({
  getStateForAction(state, action, options) {
    if (action.type === 'GO_BACK') {
      const from = beforeBack(state);
      return from === undefined ? null : original.getStateForAction(from, action, options);
    }
    const jump = action.type === 'REPLACE' ? { ...action, type: 'JUMP_TO' as const } : action;
    const changed = original.getStateForAction(state, jump, options);
    const opened = changed?.history?.at(-1);
    if (changed === null || opened === undefined) return changed;
    if (!OPENING.has(action.type) && !CHANGING.has(action.type)) return changed;
    const adds = action.type !== 'REPLACE' && state.history.at(-1)?.key !== opened.key;
    const history = adds ? addLast(state.history, opened) : changeLast(state.history, opened);
    return { ...changed, history };
  },
  getRehydratedState(opened, options) {
    const linked = original.getRehydratedState(opened, options);
    const link = linked.routes[linked.index];
    const waiting = waitingLink(opened);
    const started = waiting?.start;
    if (waiting === undefined || link === undefined || started?.stale === false) return linked;
    const start =
      started === undefined
        ? original.getInitialState(options)
        : original.getRehydratedState(
            { index: started.index ?? 0, routes: started.routes },
            options,
          );
    if (start.index === linked.index) return linked;
    return {
      ...linked,
      routes: start.routes.map((route) => (route.name === link.name ? link : route)),
      history: [...start.history, ...linked.history],
    };
  },
});
