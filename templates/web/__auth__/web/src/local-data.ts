import { useEffect, useMemo } from 'react';
import type { QueryClient } from '@tanstack/react-query';
import {
  type ScopedPersistenceLifecycleState,
  WebStorageScopedPersistenceRegistryStore,
} from '@baukit/data-contracts';
import { type SessionPersistence, useSessionPersistence } from '@baukit/data-contracts/react';
import type { SessionExpiredReason } from '@baukit/auth-web';

import { analytics } from './analytics';
import { setApiSessionSubject } from './api-session';
import { createProductPersistenceLifecycle } from './persistence-lifecycle';
import { accountConsent } from './consent';
import { PRODUCT_NAME } from './product';
import { profileErasureMarker } from './erasure-marker';

const registry = new WebStorageScopedPersistenceRegistryStore(
  () => localStorage,
  `${PRODUCT_NAME}:local-data-registry:v1`,
);

interface CachePartition {
  close(): Promise<void>;
}

export type LocalDataState = ScopedPersistenceLifecycleState<CachePartition>;
export type AuthenticatedLocalData = SessionPersistence<CachePartition>;

/** Retain is the generated default; add Dexie opening inside `open` when persistence is added. */
export function useAuthenticatedLocalData(
  profileId: string | undefined,
  sessionExpiredReason: SessionExpiredReason | undefined,
  queryClient: QueryClient,
): AuthenticatedLocalData {
  const lifecycle = useMemo(
    () =>
      createProductPersistenceLifecycle<CachePartition>({
        registry,
        erasureMarker: profileErasureMarker,
        open: () => Promise.resolve({ close: () => Promise.resolve() }),
        erase: ({ subject }) => {
          accountConsent.forget(subject);
          queryClient.clear();
          return Promise.resolve();
        },
        resetUserScopedState: () => {
          queryClient.clear();
          analytics.reset();
        },
      }),
    [queryClient],
  );
  const apiSubject = sessionExpiredReason === undefined ? profileId : undefined;
  useEffect(() => {
    setApiSessionSubject(apiSubject);
  }, [apiSubject]);
  return useSessionPersistence(lifecycle, { profileId, sessionExpiredReason });
}
