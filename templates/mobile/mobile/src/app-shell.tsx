import {
  createContext,
  type PropsWithChildren,
  type ReactElement,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useState,
} from 'react';
import { ActivityIndicator, StyleSheet, View } from 'react-native';
import * as SQLite from 'expo-sqlite';
import type { AnalyticsClient, ConsentState } from '@baukit/analytics-core';
import type { ConsentNotice } from '@baukit/api-runtime/consent';
import { ignoreFailure } from '@baukit/async';
import { InMemoryRecordStore, type RecordStore } from '@baukit/data-contracts';
import { PurchasesProvider } from '@baukit/purchases-core/react';
import type { TelemetryClient } from '@baukit/telemetry-native';

import { loadAnalytics } from './analytics';
import { ApiUnavailableBanner, ThemedErrorBoundary } from './app-status';
import { AppFlags } from './flags';
import type { ProductEvent } from './analytics-client';
import {
  AppPreferenceRuntime,
  defaultAppPreferences,
  type AppPreferenceRecord,
  type AppPreferences,
  type ThemePreference,
} from './app-preferences';
import { initializeI18n } from './localization/i18n';
import { purchaseFlow } from './purchases';
import { createAppPreferenceRecordStore } from './record-store';
import { AppThemeProvider, lightTheme } from './theme';
import { PRODUCT_NAME } from './product';
import { ScreenMarker } from './screen-marker';

const DEVICE_PREFERENCE_SUBJECT = 'device';

export interface AnalyticsConsent {
  readonly analytics: AnalyticsClient<ProductEvent> | undefined;
  readonly consent: ConsentState;
  readonly notice?: ConsentNotice | undefined;
  readonly setConsent: (consent: ConsentState) => Promise<void>;
}

export interface AppPreferencesContextValue extends AnalyticsConsent {
  readonly preferences: AppPreferences;
  readonly updatePreferences: (patch: Partial<AppPreferences>) => Promise<AppPreferences>;
  readonly resetPreferenceIdentity: () => Promise<void>;
}

interface AppShellProps extends PropsWithChildren {
  /** The account's consent. Without it, the device preference controls analytics. */
  readonly accountConsent?: Omit<AnalyticsConsent, 'analytics'>;
  readonly preferenceSubjectId?: string | null;
  readonly telemetry: Pick<TelemetryClient, 'captureError'>;
}

const AppPreferencesContext = createContext<AppPreferencesContextValue | undefined>(undefined);

interface PreferenceServices {
  readonly recordStore: RecordStore<AppPreferenceRecord> | undefined;
  readonly analytics: AnalyticsClient<ProductEvent> | undefined;
}

function usePreferenceServices(): PreferenceServices {
  const [recordStore, setRecordStore] = useState<RecordStore<AppPreferenceRecord>>();
  const [analytics, setAnalytics] = useState<AnalyticsClient<ProductEvent>>();

  useEffect(() => {
    let active = true;
    let database: SQLite.SQLiteDatabase | undefined;
    const openRecordStore = SQLite.openDatabaseAsync(`${PRODUCT_NAME}-preferences.db`)
      .then(async (opened) => {
        database = opened;
        return createAppPreferenceRecordStore(opened);
      })
      .catch(async () => {
        if (database !== undefined) {
          await ignoreFailure(database.closeAsync(), 'preferences fall back to memory');
        }
        database = undefined;
        return new InMemoryRecordStore<AppPreferenceRecord>();
      });
    void Promise.all([openRecordStore, loadAnalytics()]).then(([store, client]) => {
      if (active) {
        setRecordStore(store);
        setAnalytics(client);
      } else {
        void database?.closeAsync();
      }
    });
    return () => {
      active = false;
      void database?.closeAsync();
    };
  }, []);

  return { recordStore, analytics };
}

interface PreferenceRuntimeState {
  readonly runtime: AppPreferenceRuntime | undefined;
  readonly preferences: AppPreferences;
  readonly ready: boolean;
  readonly applyPreferences: (values: AppPreferences) => Promise<void>;
}

function usePreferenceRuntime(
  { recordStore, analytics }: PreferenceServices,
  subjectId: string | null,
  consentFromPreferences: boolean,
): PreferenceRuntimeState {
  const [preferences, setPreferences] = useState(defaultAppPreferences);
  const [ready, setReady] = useState(false);
  const runtime = useMemo(
    () =>
      recordStore === undefined ? undefined : new AppPreferenceRuntime(recordStore, setPreferences),
    [recordStore],
  );

  useEffect(
    () => () => {
      runtime?.stop();
    },
    [runtime],
  );

  const applyPreferences = useCallback(
    async (values: AppPreferences): Promise<void> => {
      if (consentFromPreferences) analytics?.setConsent(values.analyticsConsent);
      await initializeI18n(values.language);
    },
    [analytics, consentFromPreferences],
  );

  useEffect(() => {
    if (runtime === undefined || analytics === undefined) {
      return;
    }
    let active = true;
    const switched = runtime.switchIdentity(subjectId);
    void applyPreferences(runtime.preferences);
    void switched
      .then(applyPreferences)
      .catch(() => applyPreferences(defaultAppPreferences))
      .finally(() => {
        if (active) {
          setReady(true);
        }
      });
    return () => {
      active = false;
    };
  }, [analytics, applyPreferences, runtime, subjectId]);

  return { runtime, preferences, ready, applyPreferences };
}

interface PreferenceActions {
  readonly updatePreferences: AppPreferencesContextValue['updatePreferences'];
  readonly resetPreferenceIdentity: () => Promise<void>;
  readonly setConsent: (consent: ConsentState) => Promise<void>;
  readonly persistThemeMode: (mode: ThemePreference) => Promise<void>;
}

function usePreferenceActions({
  runtime,
  applyPreferences,
}: PreferenceRuntimeState): PreferenceActions {
  const updatePreferences = useCallback(
    async (patch: Partial<AppPreferences>): Promise<AppPreferences> => {
      if (runtime === undefined) {
        throw new Error('App preferences are not ready.');
      }
      const values = await runtime.update(patch);
      await applyPreferences(values);
      return values;
    },
    [applyPreferences, runtime],
  );

  const resetPreferenceIdentity = useCallback(async (): Promise<void> => {
    if (runtime === undefined) {
      return;
    }
    const reset = runtime.switchIdentity(null);
    await applyPreferences(runtime.preferences);
    await applyPreferences(await reset);
  }, [applyPreferences, runtime]);

  const setConsent = useCallback(
    async (nextConsent: ConsentState): Promise<void> => {
      await updatePreferences({ analyticsConsent: nextConsent });
    },
    [updatePreferences],
  );

  const persistThemeMode = useCallback(
    async (mode: ThemePreference): Promise<void> => {
      await updatePreferences({ theme: mode });
    },
    [updatePreferences],
  );

  return { updatePreferences, resetPreferenceIdentity, setConsent, persistThemeMode };
}

export function AppShell({
  accountConsent,
  children,
  preferenceSubjectId,
  telemetry,
}: AppShellProps): ReactElement {
  const subjectId =
    preferenceSubjectId === undefined ? DEVICE_PREFERENCE_SUBJECT : preferenceSubjectId;
  const purchases = purchaseFlow();
  const services = usePreferenceServices();
  const state = usePreferenceRuntime(services, subjectId, accountConsent === undefined);
  const { preferences } = state;
  const { analytics } = services;
  const { resetPreferenceIdentity, setConsent, updatePreferences, persistThemeMode } =
    usePreferenceActions(state);

  useEffect(() => {
    if (preferenceSubjectId === null) {
      void ignoreFailure(purchases.signOut(), 'the next sign-in replaces the store user');
    }
  }, [preferenceSubjectId, purchases]);

  const contextValue = useMemo<AppPreferencesContextValue>(
    () => ({
      analytics,
      consent: preferences.analyticsConsent,
      setConsent,
      ...accountConsent,
      preferences,
      resetPreferenceIdentity,
      updatePreferences,
    }),
    [
      accountConsent,
      analytics,
      preferences,
      resetPreferenceIdentity,
      setConsent,
      updatePreferences,
    ],
  );

  if (!state.ready) {
    return (
      <View style={styles.bootstrap}>
        <ActivityIndicator color={lightTheme.color.accent} />
      </View>
    );
  }

  return (
    <AppPreferencesContext.Provider value={contextValue}>
      <AppThemeProvider mode={preferences.theme} persistMode={persistThemeMode}>
        <PurchasesProvider flow={purchases} productId={PRODUCT_NAME}>
          <ThemedErrorBoundary telemetry={telemetry}>
            <AppFlags>
              <ApiUnavailableBanner />
              {children}
              <ScreenMarker />
            </AppFlags>
          </ThemedErrorBoundary>
        </PurchasesProvider>
      </AppThemeProvider>
    </AppPreferencesContext.Provider>
  );
}

export function useAppPreferences(): AppPreferencesContextValue {
  const value = useContext(AppPreferencesContext);
  if (value === undefined) {
    throw new Error('useAppPreferences must be used within AppShell.');
  }
  return value;
}

export function useAnalyticsConsent(): AnalyticsConsent {
  return useAppPreferences();
}

const styles = StyleSheet.create({
  bootstrap: {
    alignItems: 'center',
    justifyContent: 'center',
    flex: 1,
    backgroundColor: lightTheme.color.background,
  },
});
