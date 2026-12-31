import { useCallback, useEffect, useRef, useState } from 'react';
import type { ApiRequestInit } from '@baukit/api-runtime';
import {
  activityFailure,
  firstActivityPosition,
  readActivity,
  readArchiveResult,
  type ActivityEntry,
  type ActivityFailure,
  type ActivityPosition,
  type ActivitySearch,
} from '@baukit/api-runtime/activity';
import { useAsyncAction, type AsyncState } from '@baukit/async/react';

import { useAccountLoad } from '../permissions/use-account-load';
import { activityClient, archiveClient } from './client';

interface EntryPart<Position> {
  readonly entries: readonly ActivityEntry[];
  /** `undefined` at the end of the list. */
  readonly next: Position | undefined;
}

/** A list of entries that arrives in parts. */
interface EntrySource<Position> {
  readonly start: Position;
  readonly read: (position: Position, init: ApiRequestInit) => Promise<EntryPart<Position>>;
}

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
  /** What `failure` sorts. */
  readonly error: unknown;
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

const outcomeOf = (state: AsyncState<unknown>): Pick<ActivityFeed, 'error' | 'failure'> =>
  state.status === 'failed'
    ? { error: state.error, failure: activityFailure(state.error) }
    : { error: undefined, failure: undefined };

function useEntries<Position>(source: () => EntrySource<Position>): ActivityFeed {
  const [{ start, read }] = useState(source);
  const [older, setOlder] = useState<readonly EntryPart<Position>[]>([]);
  const nextSignal = useAbortOnUnmount();
  const first = useAccountLoad(
    useCallback((init: ApiRequestInit) => read(start, init), [read, start]),
  );
  const last = older.at(-1) ?? first.latest;
  const more = useAsyncAction(async () => {
    if (last?.next === undefined) return;
    const init = { signal: nextSignal(), passNetworkHold: true };
    const part = await read(last.next, init);
    setOlder((parts) => [...parts, part]);
  });
  const state = first.latest === undefined ? first.state : more.state;
  return {
    entries: first.latest && [first.latest, ...older].flatMap(({ entries }) => entries),
    hasMore: last?.next !== undefined,
    added: older.at(-1)?.entries[0]?.id,
    addedNothing: older.at(-1)?.entries.length === 0,
    loading: state.status === 'running',
    ...outcomeOf(state),
    load: first.latest === undefined ? first.retry : more.run,
  };
}

/** The entries of one search. Render another search with another `key`. */
export function useFeed(search: ActivitySearch, timeZone: string): ActivityFeed {
  return useEntries<ActivityPosition>(() => ({
    start: firstActivityPosition(search, timeZone),
    read: (position, init) => readActivity(activityClient, search, position, init),
  }));
}

/** The entries of one ready result. Render another result with another `key`. */
export function useArchiveResult(id: string): ActivityFeed {
  return useEntries<string | undefined>(() => ({
    start: undefined,
    read: (cursor, init) => readArchiveResult(archiveClient, id, cursor, init),
  }));
}
