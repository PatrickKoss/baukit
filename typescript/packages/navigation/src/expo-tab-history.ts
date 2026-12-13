import type { Tabs } from 'expo-router';
import type { ComponentProps } from 'react';

type RouterOverride = NonNullable<ComponentProps<typeof Tabs>['UNSTABLE_router']>;
type TabHistory = Parameters<
  ReturnType<RouterOverride>['getStateForAction'] & object
>[0]['history'];

/** Expo Router builds a new object for the parameters of each action, so they compare by content. */
const contentOf = (params: TabHistory[number]['params']) => JSON.stringify(params ?? {});

function sameScreen(left: TabHistory[number] | undefined, right: TabHistory[number]): boolean {
  return left?.key === right.key && contentOf(left.params) === contentOf(right.params);
}

/** `history` with its last screen replaced by `next`, and without showing one screen twice in a row. */
function replaceLast(history: TabHistory, next: TabHistory[number]): TabHistory {
  const earlier = history.slice(0, -1);
  return sameScreen(earlier.at(-1), next) ? earlier : [...earlier, next];
}

/**
 * Makes `router.replace` between tabs replace the open screen in the tab history. Expo Router drops
 * another entry instead, so Back then opens the wrong screen or leaves the app. Pass it to `Tabs` as
 * `UNSTABLE_router`, together with `backBehavior="fullHistory"`.
 */
export const fullTabHistory: RouterOverride = (original) => ({
  getStateForAction(state, action, options) {
    if (action.type !== 'REPLACE') return original.getStateForAction(state, action, options);
    const jumped = original.getStateForAction(state, { ...action, type: 'JUMP_TO' }, options);
    const opened = jumped?.history?.at(-1);
    if (jumped === null || opened === undefined) return jumped;
    return { ...jumped, history: replaceLast(state.history, opened) };
  },
});
