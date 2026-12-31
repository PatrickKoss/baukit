import { useCallback, useState } from 'react';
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

import { useAccountLoad } from '../permissions/use-account-load';
import { activityClient, archiveClient } from './client';

/** A list of entries that arrives in parts. */
interface EntrySource<Position> {
  readonly start: Position;
  readonly read: (
    position: Position,
    init: ApiRequestInit,
  ) => Promise<{
    readonly entries: readonly ActivityEntry[];
    /** `undefined` at the end of the list. */
    readonly next: Position | undefined;
  }>;
}

interface Request<Position> {
  readonly position: Position;
  /** The entries before the ones that this request reads. */
  readonly shown: readonly ActivityEntry[];
  readonly pressed: boolean;
}

export interface ActivityFeed {
  /** `undefined` until the first entries arrived. */
  readonly entries: readonly ActivityEntry[] | undefined;
  readonly hasMore: boolean;
  /** How many entries were there before the last press on "More entries", once its answer is here. */
  readonly shownBefore: number | undefined;
  readonly loading: boolean;
  readonly failure: ActivityFailure | undefined;
  /** What `failure` sorts. */
  readonly error: unknown;
  /** Reads the next entries, or again what failed. */
  readonly load: () => void;
}

function useEntries<Position>(source: () => EntrySource<Position>): ActivityFeed {
  const [{ start, read }] = useState(source);
  const [request, setRequest] = useState<Request<Position>>({
    position: start,
    shown: [],
    pressed: false,
  });
  const { latest, retry, state } = useAccountLoad(
    useCallback(
      async (init: ApiRequestInit) => {
        const { position, pressed, shown } = request;
        const passNetworkHold = pressed || init.passNetworkHold === true;
        const part = await read(position, { ...init, passNetworkHold });
        return { entries: [...shown, ...part.entries], next: part.next };
      },
      [read, request],
    ),
  );
  const loading = state.status === 'running';
  const next = latest?.next;
  const load = (): void => {
    if (loading) return;
    if (latest === undefined) retry();
    else if (next !== undefined) {
      setRequest({ position: next, shown: latest.entries, pressed: true });
    }
  };
  const error = state.status === 'failed' ? state.error : undefined;
  return {
    entries: latest?.entries ?? (request.pressed ? request.shown : undefined),
    hasMore: latest === undefined || next !== undefined,
    shownBefore: request.pressed && latest !== undefined ? request.shown.length : undefined,
    loading,
    failure: state.status === 'failed' ? activityFailure(error) : undefined,
    error,
    load,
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
