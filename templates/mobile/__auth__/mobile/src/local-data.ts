import {
  createContext,
  createElement,
  type PropsWithChildren,
  useCallback,
  useContext,
  type ReactElement,
} from 'react';
import * as Crypto from 'expo-crypto';
import * as SecureStore from 'expo-secure-store';
import * as SQLite from 'expo-sqlite';
import { ignoreFailure } from '@baukit/async';
import {
  type OpenScopedPersistenceContext,
  SecureStoreScopedPersistenceRegistryStore,
} from '@baukit/data-contracts';
import {
  type PersistenceSession,
  type SessionPersistence,
  useSessionPersistence,
} from '@baukit/data-contracts/react';
import { deleteExpoSqliteDatabase, ExpoSqliteStore } from '@baukit/data-contracts-expo-sqlite';

import type { Item } from './api';
import { loadAnalytics } from './analytics';
import { loadAccountConsent } from './consent';
import { createProductPersistenceLifecycle } from './persistence-lifecycle';
import { PRODUCT_NAME } from './product';
import { otherErasures } from './erased-profiles';
import { profileErasureMarker } from './erasure-marker';
import { eraseSuiteConnection } from './suite-connection';

function digest(value: string): Promise<string> {
  return Crypto.digestStringAsync(Crypto.CryptoDigestAlgorithm.SHA256, value);
}

const registry = new SecureStoreScopedPersistenceRegistryStore(
  {
    ...SecureStore,
    setItemAsync: (key, value) =>
      SecureStore.setItemAsync(key, value, {
        keychainAccessible: SecureStore.WHEN_UNLOCKED_THIS_DEVICE_ONLY,
      }),
  },
  `${PRODUCT_NAME}.local-data-registry.v1`,
);

async function erasePartition({ subject, storeName }: OpenScopedPersistenceContext): Promise<void> {
  try {
    await deleteExpoSqliteDatabase(
      {
        openDatabase: (name) => SQLite.openDatabaseAsync(name),
        deleteDatabase: (name) => SQLite.deleteDatabaseAsync(name),
      },
      `${storeName}.db`,
    );
    (await loadAccountConsent()).forget(subject);
  } finally {
    await eraseSuiteConnection(subject);
  }
}

const localDataLifecycle = createProductPersistenceLifecycle<ExpoSqliteStore<Item>>({
  registry,
  digest,
  erasureMarker: profileErasureMarker,
  erase: erasePartition,
  open: async ({ storeName }) => {
    const database = await SQLite.openDatabaseAsync(`${storeName}.db`);
    const store = new ExpoSqliteStore<Item>(database, 'product', {
      closeDatabase: true,
    });
    try {
      await store.initialize();
      return store;
    } catch (cause) {
      await ignoreFailure(store.close(), 'the failed open is reported');
      throw cause;
    }
  },
  resetUserScopedState: async () => {
    const analytics = await loadAnalytics();
    analytics.reset();
  },
});

export interface AuthenticatedLocalData extends SessionPersistence<ExpoSqliteStore<Item>> {
  /** Opens the partition again after it failed with "initialization-failed". */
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
  const { profileId, account } = session;
  const retry = useCallback(() => {
    if (profileId === undefined) return;
    void ignoreFailure(
      localDataLifecycle.selectSubject(profileId, account),
      'the lifecycle state shows the failure',
    );
  }, [account, profileId]);
  const value = { ...localData, retry };
  return createElement(AuthenticatedLocalDataContext.Provider, { value }, children);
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
