import {
  createContext,
  createElement,
  type PropsWithChildren,
  useCallback,
  useContext,
  useEffect,
  type ReactElement,
} from 'react';
import * as Crypto from 'expo-crypto';
import { ignoreFailure } from '@baukit/async';
import { accountStores, type TransactionalStorageStore } from '@baukit/data-contracts';
import {
  type PersistenceSession,
  type SessionPersistence,
  useSessionPersistence,
} from '@baukit/data-contracts/react';

import { type Item, telemetry } from './api';
import { loadAnalytics } from './analytics';
import { loadAccountConsent } from './consent';
import { createProductPersistenceLifecycle } from './persistence-lifecycle';
import { otherErasures } from './erased-profiles';
import { profileErasureMarker } from './erasure-marker';
import { forgetErasureRequest } from './erasure-request';
import { reportDamagedRegistry, reportLocalDataFailure } from './local-data-failure';
import { deletePartition, openPartition, partitionRegistry } from './partition-storage';
import { openAppPreferenceStore } from './record-store';
import { eraseSuiteConnection } from './suite-connection';
import { UnansweredErasureContext } from './unanswered-erasure-context';

function digest(value: string): Promise<string> {
  return Crypto.digestStringAsync(Crypto.CryptoDigestAlgorithm.SHA256, value);
}

async function erasePreferences(profileId: string): Promise<void> {
  const store = await openAppPreferenceStore();
  try {
    await store.records.delete(profileId);
  } finally {
    await store.close();
  }
}

const stores = accountStores([
  {
    name: 'partition',
    signedOut: 'kept',
    erased: async ({ subject, storeName }) => {
      await deletePartition(storeName);
      (await loadAccountConsent()).forget(subject);
    },
  },
  {
    name: 'preferences',
    signedOut: 'kept',
    erased: ({ subject }) => erasePreferences(subject),
  },
  {
    name: 'suite-connection',
    signedOut: 'kept',
    erased: ({ subject }) => eraseSuiteConnection(subject),
  },
  {
    name: 'analytics',
    signedOut: async () => {
      const analytics = await loadAnalytics();
      analytics.reset();
    },
    erased: 'nothing-stored',
  },
]);

const localDataLifecycle = createProductPersistenceLifecycle<TransactionalStorageStore<Item>>({
  registry: partitionRegistry,
  repairDamagedRegistry: {
    report: (error) => {
      reportDamagedRegistry(error, telemetry);
    },
  },
  digest,
  erasureMarker: profileErasureMarker,
  erase: async (context) => {
    await stores.erase(context);
    await forgetErasureRequest(context.subject);
  },
  open: ({ storeName }) => openPartition(storeName),
  resetUserScopedState: stores.resetUserScopedState,
});

export interface AuthenticatedLocalData extends SessionPersistence<
  TransactionalStorageStore<Item>
> {
  /** Opens the partition again after "initialization-failed" or "unfinished-erasure-failed". */
  readonly retry: () => void;
}

const AuthenticatedLocalDataContext = createContext<AuthenticatedLocalData | undefined>(undefined);

type AuthenticatedLocalDataProviderProps = PropsWithChildren<PersistenceSession>;

/** Retain is the generated default; see docs/local-data-retention.md. */
export function AuthenticatedLocalDataProvider({
  children,
  ...session
}: AuthenticatedLocalDataProviderProps): ReactElement {
  const localData = useSessionPersistence(localDataLifecycle, { ...session, otherErasures });
  useEffect(() => {
    reportLocalDataFailure(localData.state, telemetry);
  }, [localData.state]);
  const { profileId, account } = session;
  const retry = useCallback(() => {
    if (profileId === undefined) return;
    void ignoreFailure(
      localDataLifecycle.selectSubject(profileId, account),
      'the lifecycle state shows the failure',
    );
  }, [account, profileId]);
  const value = { ...localData, retry };
  return createElement(
    AuthenticatedLocalDataContext.Provider,
    { value },
    createElement(UnansweredErasureContext.Provider, { value: localData }, children),
  );
}

export function useAuthenticatedLocalData(): AuthenticatedLocalData {
  const localData = useContext(AuthenticatedLocalDataContext);
  if (localData === undefined) {
    throw new Error(
      'useAuthenticatedLocalData must be used within AuthenticatedLocalDataProvider.',
    );
  }
  return localData;
}
