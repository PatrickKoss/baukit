import { useCallback, useEffect, useState } from 'react';
import { AppState } from 'react-native';
import type { ApiRequestInit } from '@baukit/api-runtime';
import {
  archiveRequestFailure,
  nextArchiveCheck,
  type ArchivePeriod,
  type ArchiveRequest,
  type ArchiveRequestFailure,
} from '@baukit/api-runtime/activity';
import { useAsyncAction } from '@baukit/async/react';

import { useAccountLoad, type AccountLoad } from '../permissions/use-account-load';
import { archiveClient } from './client';

const loadRequests = (init: ApiRequestInit): Promise<readonly ArchiveRequest[]> =>
  archiveClient.requests(init);

const isInFront = (): boolean => AppState.currentState === 'active';

/** Loads the list again when a state changes, but only while the app is in front. */
function useCurrentRequests(): AccountLoad<readonly ArchiveRequest[]> {
  const requests = useAccountLoad(loadRequests);
  const { latest, reload, state } = requests;
  useEffect(() => {
    if (latest === undefined || state.status === 'running') return undefined;
    const wait = nextArchiveCheck(latest);
    if (wait === undefined) return undefined;
    const timer = setTimeout(() => {
      if (isInFront()) reload();
    }, wait);
    return () => {
      clearTimeout(timer);
    };
  }, [latest, reload, state]);
  useEffect(() => {
    const subscription = AppState.addEventListener('change', () => {
      if (isInFront()) reload();
    });
    return () => {
      subscription.remove();
    };
  }, [reload]);
  return requests;
}

export interface ArchiveRequests {
  readonly requests: AccountLoad<readonly ArchiveRequest[]>;
  readonly asking: boolean;
  /** Whether the server took the last request. */
  readonly asked: boolean;
  readonly failure: ArchiveRequestFailure | undefined;
  readonly ask: (period: ArchivePeriod) => void;
  /** Forgets how the last request ended. */
  readonly reset: () => void;
}

export function useArchiveRequests(): ArchiveRequests {
  const requests = useCurrentRequests();
  const { reload } = requests;
  const [closedUntil, setClosedUntil] = useState(0);
  const { reset, run, state } = useAsyncAction(
    useCallback(
      async (period: ArchivePeriod) => {
        try {
          await archiveClient.request(period, { passNetworkHold: true });
          return undefined;
        } catch (error) {
          const failure = archiveRequestFailure(error);
          if (failure.code === 'limit') setClosedUntil(failure.retryAt ?? 0);
          return failure;
        } finally {
          reload();
        }
      },
      [reload],
    ),
  );
  const failure = state.status === 'done' ? state.value : undefined;
  return {
    requests,
    asking: state.status === 'running',
    asked: state.status === 'done' && failure === undefined,
    failure,
    ask: (period) => {
      if (Date.now() >= closedUntil) run(period);
    },
    reset,
  };
}
