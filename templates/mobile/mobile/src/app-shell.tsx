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
import { ActivityIndicator, StyleSheet, useColorScheme, View } from 'react-native';
import * as SQLite from 'expo-sqlite';
import type { AnalyticsClient, ConsentState } from '@baukit/analytics-core';
import type { ConsentNotice } from '@baukit/api-runtime/consent';
import { ignoreFailure, runInBackground } from '@baukit/async';
import { InMemoryRecordStore, type RecordStore } from '@baukit/data-contracts';
import type { AppearanceValues, LastUsedAppearance } from '@baukit/preferences-core';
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
} from './app-preferences';
import { initializeI18n } from './localization/i18n';
import { purchaseFlow } from './purchases';
import { createAppPreferenceRecordStore } from './record-store';
import { createDeviceAppearance } from './settings/device-appearance';
import { AppThemeProvider, createTheme, resolveThemeScheme } from './theme';
import { PRODUCT_NAME } from './product';
import { ScreenMarker } from './screen-marker';

const DEVICE_PREFERENCE_SUBJECT = 'device';

export interface AnalyticsConsent {
  readonly analytics: AnalyticsClient<ProductEvent> | undefined;
  readonly consent: ConsentState;
  readonly notice?: ConsentNotice | undefined;
  /** True when this device keeps the choice, not the account. */
  readonly onDevice?: boolean;
  /** True until the choice of the account was read. */
  readonly loading?: boolean;
  /** Reads the choice of the account from the server again. */
  readonly refresh?: (() => void) | undefined;
  readonly setConsent: (consent: ConsentState) => Promise<void>;
}

export interface AppPreferencesContextValue extends AnalyticsConsent {
  readonly preferences: AppPreferences;
  readonly updatePreferences: (patch: Partial<AppPreferences>) => Promise<AppPreferences>;
  readonly resetPreferenceIdentity: () => Promise<void>;
}

interface AppShellProps extends PropsWithChildren {
  /** The account's consent. Without it, the device preference controls analytics. */
  readonly accountConsent?: Omit<AnalyticsConsent, 'analytics' | 'onDevice'>;
  readonly preferenceSubjectId?: string | null;
  /**
   * The `refreshRevision` of the sync status, if a sync writes the preferences. A new number reads
   * them again.
   */
  readonly syncRevision?: number;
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

interface UnsavedConsent {
  /** The refusal that analytics follows until it or a later choice is saved. */
  readonly refusal?: { readonly choice: ConsentState };
  /** True when the last save of a choice failed. */
  readonly failed: boolean;
}

const NOTHING_UNSAVED: UnsavedConsent = { failed: false };

interface DeviceConsent {
  /** Applies the saved choice, unless a refusal is not saved yet. */
  readonly apply: (saved: ConsentState) => void;
  /** Applies a refusal before `save` runs. */
  readonly choose: <T>(choice: ConsentState, save: () => Promise<T>) => Promise<T>;
  readonly forgetSubject: () => void;
}

function createDeviceConsent(
  analytics: AnalyticsClient<ProductEvent> | undefined,
  publish: (unsaved: UnsavedConsent) => void,
): DeviceConsent {
  let unsaved = NOTHING_UNSAVED;
  let subject = Symbol('subject');
  const update = (next: UnsavedConsent): void => {
    unsaved = next;
    publish(next);
  };
  return {
    apply: (saved) => {
      analytics?.setConsent(unsaved.refusal?.choice ?? saved);
    },
    choose: async (choice, save) => {
      const chooser = subject;
      if (choice !== 'granted') {
        analytics?.setConsent(choice);
        update({ ...unsaved, refusal: { choice } });
      }
      const answered = unsaved.refusal;
      try {
        const saved = await save();
        if (chooser === subject) {
          update(unsaved.refusal === answered ? NOTHING_UNSAVED : { ...unsaved, failed: false });
        }
        return saved;
      } catch (error) {
        if (chooser === subject) update({ ...unsaved, failed: true });
        throw error;
      }
    },
    forgetSubject: () => {
      subject = Symbol('subject');
      update(NOTHING_UNSAVED);
    },
  };
}

interface PreferenceRuntimeState {
  readonly runtime: AppPreferenceRuntime | undefined;
  readonly preferences: AppPreferences;
  /** The colors on screen: the last used ones until the preferences of this subject are read. */
  readonly appearance: AppearanceValues;
  /** True once the preferences of this subject are read. */
  readonly settled: boolean;
  readonly ready: boolean;
  readonly deviceConsent: DeviceConsent;
  readonly unsavedConsent: UnsavedConsent;
  readonly applyPreferences: (values: AppPreferences) => Promise<void>;
}

function usePreferenceRuntime(
  { recordStore, analytics }: PreferenceServices,
  subjectId: string | null,
  consentFromPreferences: boolean,
  lastUsed: LastUsedAppearance,
): PreferenceRuntimeState {
  const [preferences, setPreferences] = useState(defaultAppPreferences);
  const [settledSubject, setSettledSubject] = useState<string | null>();
  const { mode, primary, secondary } = preferences;
  const settled = settledSubject === subjectId;
  const appearance = useMemo(
    () => (settled ? { mode, primary, secondary } : lastUsed.read()),
    [lastUsed, mode, primary, secondary, settled],
  );
  const runtime = useMemo(
    () =>
      recordStore === undefined
        ? undefined
        : new AppPreferenceRuntime(recordStore, setPreferences, () => lastUsed.read()),
    [lastUsed, recordStore],
  );

  useEffect(
    () => () => {
      runtime?.stop();
    },
    [runtime],
  );

  const [unsavedConsent, setUnsavedConsent] = useState(NOTHING_UNSAVED);
  const deviceConsent = useMemo(
    () => createDeviceConsent(consentFromPreferences ? analytics : undefined, setUnsavedConsent),
    [analytics, consentFromPreferences],
  );
  const applyPreferences = useCallback(
    async (values: AppPreferences): Promise<void> => {
      deviceConsent.apply(values.analyticsConsent);
      await initializeI18n(values.language);
    },
    [deviceConsent],
  );

  useEffect(() => {
    if (runtime === undefined || analytics === undefined) {
      return;
    }
    let active = true;
    deviceConsent.forgetSubject();
    const switched = runtime.switchIdentity(subjectId);
    void applyPreferences(runtime.preferences);
    void switched
      .then((values) => {
        lastUsed.write(values);
        return applyPreferences(values);
      })
      .catch(() => applyPreferences(defaultAppPreferences))
      .finally(() => {
        if (active) {
          setSettledSubject(subjectId);
        }
      });
    return () => {
      active = false;
    };
  }, [analytics, applyPreferences, deviceConsent, lastUsed, runtime, subjectId]);

  return {
    runtime,
    preferences,
    appearance,
    settled,
    ready: settledSubject !== undefined,
    deviceConsent,
    unsavedConsent,
    applyPreferences,
  };
}

function useSyncedPreferences(
  { runtime, settled, applyPreferences }: PreferenceRuntimeState,
  syncRevision: number | undefined,
  lastUsed: LastUsedAppearance,
  telemetry: AppShellProps['telemetry'],
): void {
  useEffect(() => {
    if (runtime === undefined || !settled || syncRevision === undefined) {
      return;
    }
    const shown = runtime.preferences;
    const reload = async (): Promise<void> => {
      const values = await runtime.refresh();
      if (values === shown || !runtime.ready) {
        return;
      }
      lastUsed.write(values);
      await applyPreferences(values);
    };
    runInBackground(reload(), (error) => {
      void telemetry.captureError(error);
    });
  }, [applyPreferences, lastUsed, runtime, settled, syncRevision, telemetry]);
}

interface PreferenceActions {
  readonly updatePreferences: AppPreferencesContextValue['updatePreferences'];
  readonly resetPreferenceIdentity: () => Promise<void>;
  readonly setConsent: (consent: ConsentState) => Promise<void>;
  readonly persistAppearance: (patch: Partial<AppearanceValues>) => Promise<void>;
}

function usePreferenceActions(
  { runtime, deviceConsent, applyPreferences }: PreferenceRuntimeState,
  lastUsed: LastUsedAppearance,
): PreferenceActions {
  const updatePreferences = useCallback(
    async (patch: Partial<AppPreferences>): Promise<AppPreferences> => {
      if (runtime === undefined) {
        throw new Error('App preferences are not ready.');
      }
      const save = () => runtime.update(patch);
      const { analyticsConsent } = patch;
      const values = await (analyticsConsent === undefined
        ? save()
        : deviceConsent.choose(analyticsConsent, save));
      lastUsed.write(values);
      await applyPreferences(values);
      return values;
    },
    [applyPreferences, deviceConsent, lastUsed, runtime],
  );

  const resetPreferenceIdentity = useCallback(async (): Promise<void> => {
    if (runtime === undefined) {
      return;
    }
    deviceConsent.forgetSubject();
    const reset = runtime.switchIdentity(null);
    await applyPreferences(runtime.preferences);
    await applyPreferences(await reset);
  }, [applyPreferences, deviceConsent, runtime]);

  const setConsent = useCallback(
    async (nextConsent: ConsentState): Promise<void> => {
      await updatePreferences({ analyticsConsent: nextConsent });
    },
    [updatePreferences],
  );

  const persistAppearance = useCallback(
    async (patch: Partial<AppearanceValues>): Promise<void> => {
      await updatePreferences(patch);
    },
    [updatePreferences],
  );

  return { updatePreferences, resetPreferenceIdentity, setConsent, persistAppearance };
}

export function AppShell({
  accountConsent,
  children,
  preferenceSubjectId,
  syncRevision,
  telemetry,
}: AppShellProps): ReactElement {
  const subjectId =
    preferenceSubjectId === undefined ? DEVICE_PREFERENCE_SUBJECT : preferenceSubjectId;
  const purchases = purchaseFlow();
  const services = usePreferenceServices();
  const systemScheme = useColorScheme();
  const [lastUsed] = useState(() => createDeviceAppearance(telemetry));
  const state = usePreferenceRuntime(services, subjectId, accountConsent === undefined, lastUsed);
  useSyncedPreferences(state, syncRevision, lastUsed, telemetry);
  const { appearance, preferences, unsavedConsent } = state;
  const { analytics } = services;
  const { resetPreferenceIdentity, setConsent, updatePreferences, persistAppearance } =
    usePreferenceActions(state, lastUsed);

  useEffect(() => {
    if (preferenceSubjectId === null) {
      void ignoreFailure(purchases.signOut(), 'the next sign-in replaces the store user');
    }
  }, [preferenceSubjectId, purchases]);

  const contextValue = useMemo<AppPreferencesContextValue>(
    () => ({
      analytics,
      ...(accountConsent ?? {
        consent: unsavedConsent.refusal?.choice ?? preferences.analyticsConsent,
        notice: unsavedConsent.failed ? 'not_saved' : undefined,
        onDevice: true,
        setConsent,
      }),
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
      unsavedConsent,
      updatePreferences,
    ],
  );

  if (!state.ready) {
    const { color } = createTheme(resolveThemeScheme(appearance.mode, systemScheme), appearance);
    return (
      <View style={[styles.bootstrap, { backgroundColor: color.background }]}>
        <ActivityIndicator color={color.accentControl} />
      </View>
    );
  }

  return (
    <AppPreferencesContext.Provider value={contextValue}>
      <AppThemeProvider appearance={appearance} persistAppearance={persistAppearance}>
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
  },
});
