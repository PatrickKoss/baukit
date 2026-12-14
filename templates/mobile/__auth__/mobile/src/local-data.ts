import {
  createContext,
  createElement,
  type PropsWithChildren,
  useContext,
  useEffect,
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
import { type SessionPersistence, useSessionPersistence } from '@baukit/data-contracts/react';
import type { SessionExpiredReason } from '@baukit/auth-native';
import { deleteExpoSqliteDatabase, ExpoSqliteStore } from '@baukit/data-contracts-expo-sqlite';

import type { Item } from './api';
import { setApiSessionSubject } from './api-session';
import { loadAnalytics } from './analytics';
import { loadAccountConsent } from './consent';
import { createProductPersistenceLifecycle } from './persistence-lifecycle';
import { PRODUCT_NAME } from './product';
import { profileErasureMarker } from './erasure-marker';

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
  await deleteExpoSqliteDatabase(
    {
      openDatabase: (name) => SQLite.openDatabaseAsync(name),
      deleteDatabase: (name) => SQLite.deleteDatabaseAsync(name),
    },
    `${storeName}.db`,
  );
  (await loadAccountConsent()).forget(subject);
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

export type AuthenticatedLocalData = SessionPersistence<ExpoSqliteStore<Item>>;

const AuthenticatedLocalDataContext = createContext<AuthenticatedLocalData | undefined>(undefined);

interface AuthenticatedLocalDataProviderProps extends PropsWithChildren {
  readonly profileId: string | undefined;
  readonly sessionExpiredReason: SessionExpiredReason | undefined;
}

/** Retain is the generated default; see docs/local-data-retention.md. */
export function AuthenticatedLocalDataProvider({
  children,
  profileId,
  sessionExpiredReason,
}: AuthenticatedLocalDataProviderProps): ReactElement {
  const apiSubject = sessionExpiredReason === undefined ? profileId : undefined;
  useEffect(() => {
    setApiSessionSubject(apiSubject);
  }, [apiSubject]);
  const localData = useSessionPersistence(localDataLifecycle, { profileId, sessionExpiredReason });
  return createElement(AuthenticatedLocalDataContext.Provider, { value: localData }, children);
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
