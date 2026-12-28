import { useCallback, useEffect, useRef, useState } from 'react';
import type { ApiRequestInit } from '@baukit/api-runtime';
import {
  activityFailure,
  firstActivityPosition,
  readActivity,
  type ActivityEntry,
  type ActivityFailure,
  type ActivityPart,
  type ActivitySearch,
} from '@baukit/api-runtime/activity';
import { useAsyncAction, type AsyncState } from '@baukit/async/react';

import { useAccountLoad } from '../permissions/use-account-load';
import { activityClient } from './client';

export interface ActivityFeed {
  /** `undefined` until the first entries arrived. */
  readonly entries: readonly ActivityEntry[] | undefined;
  readonly hasMore: boolean;
  /** The first entry that the last press on "More entries" added. */
  readonly added: string | undefined;
  /** Whether the last press on "More entries" found no older ones. */
  readonly addedNothing: boolean;
  readonly loading: boolean;
  readonly failure: ActivityFailure | undefined;
  /** Reads the next entries, or again what failed. */
  readonly load: () => void;
}

function useAbortOnUnmount(): () => AbortSignal {
  const controller = useRef<AbortController>(undefined);
  useEffect(
    () => () => {
      controller.current?.abort();
    },
    [],
  );
  return useCallback(() => {
    controller.current = new AbortController();
    return controller.current.signal;
  }, []);
}

const failureOf = (state: AsyncState<unknown>): ActivityFailure | undefined =>
  state.status === 'failed' ? activityFailure(state.error) : undefined;

/** The entries of one search. Render another search with another `key`. */
export function useFeed(search: ActivitySearch, timeZone: string): ActivityFeed {
  const [fixed] = useState({ search, start: firstActivityPosition(search, timeZone) });
  const [older, setOlder] = useState<readonly ActivityPart[]>([]);
  const nextSignal = useAbortOnUnmount();
  const first = useAccountLoad(
    useCallback(
      (init: ApiRequestInit) => readActivity(activityClient, fixed.search, fixed.start, init),
      [fixed],
    ),
  );
  const last = older.at(-1) ?? first.latest;
  const more = useAsyncAction(async () => {
    if (last?.next === undefined) return;
    const init = { signal: nextSignal(), passNetworkHold: true };
    const part = await readActivity(activityClient, fixed.search, last.next, init);
    setOlder((parts) => [...parts, part]);
  });
  const state = first.latest === undefined ? first.state : more.state;
  return {
    entries: first.latest && [first.latest, ...older].flatMap(({ entries }) => entries),
    hasMore: last?.next !== undefined,
    added: older.at(-1)?.entries[0]?.id,
    addedNothing: older.at(-1)?.entries.length === 0,
    loading: state.status === 'running',
    failure: failureOf(state),
    load: first.latest === undefined ? first.retry : more.run,
  };
}
