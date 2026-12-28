import { useCallback, useState } from 'react';
import type { ApiRequestInit } from '@baukit/api-runtime';
import {
  activityFailure,
  firstActivityPosition,
  readActivity,
  type ActivityEntry,
  type ActivityFailure,
  type ActivityPosition,
  type ActivitySearch,
} from '@baukit/api-runtime/activity';

import { useAccountLoad } from '../permissions/use-account-load';
import { activityClient } from './client';

interface Request {
  readonly position: ActivityPosition;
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
  /** Reads the next entries, or again what failed. */
  readonly load: () => void;
}

/** The entries of one search. Render another search with another `key`. */
export function useFeed(search: ActivitySearch, timeZone: string): ActivityFeed {
  const [fixed] = useState(search);
  const [request, setRequest] = useState<Request>(() => ({
    position: firstActivityPosition(search, timeZone),
    shown: [],
    pressed: false,
  }));
  const { latest, retry, state } = useAccountLoad(
    useCallback(
      async (init: ApiRequestInit) => {
        const { position, pressed, shown } = request;
        const passNetworkHold = pressed || init.passNetworkHold === true;
        const part = await readActivity(activityClient, fixed, position, {
          ...init,
          passNetworkHold,
        });
        return { entries: [...shown, ...part.entries], next: part.next };
      },
      [fixed, request],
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
  return {
    entries: latest?.entries ?? (request.pressed ? request.shown : undefined),
    hasMore: latest === undefined || next !== undefined,
    shownBefore: request.pressed && latest !== undefined ? request.shown.length : undefined,
    loading,
    failure: state.status === 'failed' ? activityFailure(state.error) : undefined,
    load,
  };
}
