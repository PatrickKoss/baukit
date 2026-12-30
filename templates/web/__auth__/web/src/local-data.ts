import { useCallback, useMemo } from 'react';
import type { QueryClient } from '@tanstack/react-query';
import { ignoreFailure } from '@baukit/async';
import {
  accountStores,
  type ScopedPersistenceLifecycleState,
  WebStorageScopedPersistenceRegistryStore,
} from '@baukit/data-contracts';
import {
  type PersistenceSession,
  type SessionPersistence,
  useSessionPersistence,
} from '@baukit/data-contracts/react';

import { analytics } from './analytics';
import { telemetry } from './api';
import { createProductPersistenceLifecycle } from './persistence-lifecycle';
import { accountConsent } from './consent';
import { PRODUCT_NAME } from './product';
import { otherErasures } from './erased-profiles';
import { profileErasureMarker } from './erasure-marker';
import { forgetErasureRequest } from './erasure-request';
import { eraseSuiteConnection } from './suite-connection';

const registry = new WebStorageScopedPersistenceRegistryStore(
  () => localStorage,
  `${PRODUCT_NAME}:local-data-registry:v1`,
);

function reportDamagedRegistry(error: Error): void {
  void telemetry.captureError(error, { componentName: 'local data registry' });
}

interface CachePartition {
  close(): Promise<void>;
}

export type LocalDataState = ScopedPersistenceLifecycleState<CachePartition>;
export interface AuthenticatedLocalData extends SessionPersistence<CachePartition> {
  /** Opens the partition again after "initialization-failed" or "unfinished-erasure-failed". */
  readonly retry: () => void;
}

/** Retain is the generated default; add Dexie opening inside `open` when persistence is added. */
export function useAuthenticatedLocalData(
  session: PersistenceSession,
  queryClient: QueryClient,
): AuthenticatedLocalData {
  const lifecycle = useMemo(() => {
    const stores = accountStores([
      {
        name: 'query-cache',
        signedOut: () => {
          queryClient.clear();
        },
        erased: () => {
          queryClient.clear();
        },
      },
      {
        name: 'analytics',
        signedOut: () => {
          analytics.reset();
        },
        erased: 'nothing-stored',
      },
      {
        name: 'account-consent',
        signedOut: 'kept',
        erased: ({ subject }) => {
          accountConsent.forget(subject);
        },
      },
      {
        name: 'suite-connection',
        signedOut: 'kept',
        erased: ({ subject }) => eraseSuiteConnection(subject),
      },
    ]);
    return createProductPersistenceLifecycle<CachePartition>({
      registry,
      repairDamagedRegistry: { report: reportDamagedRegistry },
      erasureMarker: profileErasureMarker,
      open: () => Promise.resolve({ close: () => Promise.resolve() }),
      erase: async (context) => {
        await stores.erase(context);
        await forgetErasureRequest(context.subject);
      },
      resetUserScopedState: stores.resetUserScopedState,
    });
  }, [queryClient]);
  const { profileId, account } = session;
  const retry = useCallback(() => {
    if (profileId === undefined) return;
    void ignoreFailure(
      lifecycle.selectSubject(profileId, account),
      'the lifecycle state shows the failure',
    );
  }, [account, lifecycle, profileId]);
  return { ...useSessionPersistence(lifecycle, { ...session, otherErasures }), retry };
}
