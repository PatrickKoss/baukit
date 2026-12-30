import {
  createContext,
  type PropsWithChildren,
  type ReactElement,
  useContext,
  useEffect,
  useMemo,
  useState,
} from 'react';
import { ActivityIndicator, StyleSheet, View } from 'react-native';
import type { AnalyticsClient, ConsentState } from '@baukit/analytics-core';
import type { ConsentNotice } from '@baukit/api-runtime/consent';
import { ignoreFailure } from '@baukit/async';
import { InMemoryRecordStore, type RecordStore } from '@baukit/data-contracts';
import { PurchasesProvider } from '@baukit/purchases-core/react';
import type { TelemetryClient } from '@baukit/telemetry-native';

import { loadAnalytics } from './analytics';
import { ApiUnavailableBanner, ThemedErrorBoundary } from './app-status';
import { reportStorageFailure } from './failure-report';
import { AppFlags } from './flags';
import type { ProductEvent } from './analytics-client';
import {
  type PreferenceServices,
  usePreferenceActions,
  usePreferenceRuntime,
  useSyncedPreferences,
} from './app-preference-state';
import type { AppPreferenceRecord, AppPreferences } from './app-preferences';
import { purchaseFlow } from './purchases';
import { type AppPreferenceStore, openAppPreferenceStore } from './record-store';
import { createDeviceAppearance } from './settings/device-appearance';
import { AppThemeProvider, createTheme, resolveThemeScheme, useDeviceScheme } from './theme';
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

function usePreferenceServices(
  telemetry: Pick<TelemetryClient, 'captureError'>,
): PreferenceServices {
  const [recordStore, setRecordStore] = useState<RecordStore<AppPreferenceRecord>>();
  const [analytics, setAnalytics] = useState<AnalyticsClient<ProductEvent>>();

  useEffect(() => {
    let active = true;
    let opened: AppPreferenceStore | undefined;
    const openRecordStore = openAppPreferenceStore().then(
      (store) => {
        opened = store;
        return store.records;
      },
      (error: unknown) => {
        reportStorageFailure(telemetry, {
          message: 'The preferences did not open. The app keeps them until it ends.',
          error,
          componentName: 'preferences',
        });
        return new InMemoryRecordStore<AppPreferenceRecord>();
      },
    );
    void Promise.all([openRecordStore, loadAnalytics()]).then(([store, client]) => {
      if (active) {
        setRecordStore(store);
        setAnalytics(client);
      } else {
        void opened?.close();
      }
    });
    return () => {
      active = false;
      void opened?.close();
    };
  }, [telemetry]);

  return { recordStore, analytics };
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
  const services = usePreferenceServices(telemetry);
  const systemScheme = useDeviceScheme();
  const [lastUsed] = useState(() => createDeviceAppearance(telemetry));
  const state = usePreferenceRuntime(services, subjectId, accountConsent === undefined, lastUsed);
  useSyncedPreferences(state, syncRevision, telemetry);
  const { appearance, preferences, unsavedConsent } = state;
  const { analytics } = services;
  const { resetPreferenceIdentity, setConsent, updatePreferences, persistAppearance } =
    usePreferenceActions(state);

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
