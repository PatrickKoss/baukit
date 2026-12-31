import { useCallback, useEffect, useMemo, useState } from 'react';
import type { AnalyticsClient, ConsentState } from '@baukit/analytics-core';
import { ignoreFailure, runInBackground } from '@baukit/async';
import type { RecordStore } from '@baukit/data-contracts';
import type { AppearanceValues, LastUsedAppearance } from '@baukit/preferences-core';
import type { TelemetryClient } from '@baukit/telemetry-native';

import type { ProductEvent } from './analytics-client';
import {
  AppPreferenceRuntime,
  defaultAppPreferences,
  type AppPreferenceRecord,
  type AppPreferences,
} from './app-preferences';
import { initializeI18n } from './localization/i18n';

export interface PreferenceServices {
  readonly recordStore: RecordStore<AppPreferenceRecord> | undefined;
  readonly analytics: AnalyticsClient<ProductEvent> | undefined;
}

interface UnsavedConsent {
  /** The refusal that analytics follows until it or a later choice is saved. */
  readonly refusal?: { readonly choice: ConsentState };
  /** True when the last save of a choice failed. */
  readonly failed: boolean;
}

const NOTHING_UNSAVED: UnsavedConsent = { failed: false };

interface DeviceConsent {
  /** Applies the choice, unless a refusal is not saved yet or a grant is still being saved. */
  readonly apply: (shown: ConsentState) => void;
  /** Applies a refusal before `save` runs. */
  readonly choose: <T>(choice: ConsentState, save: () => Promise<T>) => Promise<T>;
  readonly forgetSubject: () => void;
}

function createDeviceConsent(
  analytics: AnalyticsClient<ProductEvent> | undefined,
  publish: (unsaved: UnsavedConsent) => void,
): DeviceConsent {
  let unsaved = NOTHING_UNSAVED;
  let subject = { savingGrants: 0 };
  const update = (next: UnsavedConsent): void => {
    unsaved = next;
    publish(next);
  };
  return {
    apply: (shown) => {
      const choice = unsaved.refusal?.choice ?? shown;
      if (choice !== 'granted' || subject.savingGrants === 0) analytics?.setConsent(choice);
    },
    choose: async (choice, save) => {
      const chooser = subject;
      if (choice !== 'granted') {
        analytics?.setConsent(choice);
        update({ ...unsaved, refusal: { choice } });
      } else {
        chooser.savingGrants += 1;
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
      } finally {
        if (choice === 'granted') chooser.savingGrants -= 1;
      }
    },
    forgetSubject: () => {
      subject = { savingGrants: 0 };
      update(NOTHING_UNSAVED);
    },
  };
}

interface PreferenceAnswers {
  /**
   * Starts `operation` and applies its answer, unless another subject took over in the meantime or
   * the answer is what `shown` already has. After a failure it applies the preferences without the
   * failed change.
   */
  readonly applyAnswer: (
    operation: () => Promise<AppPreferences>,
    shown?: AppPreferences,
  ) => Promise<AppPreferences>;
  readonly switchSubject: (subjectId: string | null) => Promise<void>;
}

export interface PreferenceRuntimeState extends PreferenceAnswers {
  readonly runtime: AppPreferenceRuntime | undefined;
  readonly preferences: AppPreferences;
  /** The colors on screen: the last used ones until the preferences of this subject are read. */
  readonly appearance: AppearanceValues;
  /** True once the preferences of this subject are read. */
  readonly settled: boolean;
  readonly ready: boolean;
  readonly deviceConsent: DeviceConsent;
  readonly unsavedConsent: UnsavedConsent;
}

function usePreferenceAnswers(
  runtime: AppPreferenceRuntime | undefined,
  deviceConsent: DeviceConsent,
  lastUsed: LastUsedAppearance,
): PreferenceAnswers {
  const applyPreferences = useCallback(
    async (values: AppPreferences): Promise<void> => {
      deviceConsent.apply(values.analyticsConsent);
      await initializeI18n(values.language);
    },
    [deviceConsent],
  );
  const applyAnswer = useCallback<PreferenceAnswers['applyAnswer']>(
    async (operation, shown) => {
      if (runtime === undefined) {
        throw new Error('App preferences are not ready.');
      }
      const answer = operation();
      const { identity } = runtime;
      let values: AppPreferences;
      try {
        values = await answer;
      } catch (error) {
        if (identity === runtime.identity) {
          await ignoreFailure(
            applyPreferences(runtime.preferences),
            'the caller gets the first one',
          );
        }
        throw error;
      }
      if (identity === runtime.identity && values !== shown) {
        lastUsed.write(runtime.savedPreferences);
        await applyPreferences(values);
      }
      return values;
    },
    [applyPreferences, lastUsed, runtime],
  );
  const switchSubject = useCallback(
    async (nextSubjectId: string | null): Promise<void> => {
      if (runtime === undefined) {
        return;
      }
      deviceConsent.forgetSubject();
      const switched = applyAnswer(() => runtime.switchIdentity(nextSubjectId));
      await Promise.all([applyPreferences(runtime.preferences), switched]);
    },
    [applyAnswer, applyPreferences, deviceConsent, runtime],
  );

  return { applyAnswer, switchSubject };
}

export function usePreferenceRuntime(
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
  const { applyAnswer, switchSubject } = usePreferenceAnswers(runtime, deviceConsent, lastUsed);

  useEffect(() => {
    if (runtime === undefined || analytics === undefined) {
      return;
    }
    let active = true;
    void ignoreFailure(switchSubject(subjectId), 'the defaults stay applied').finally(() => {
      if (active) {
        setSettledSubject(subjectId);
      }
    });
    return () => {
      active = false;
    };
  }, [analytics, runtime, subjectId, switchSubject]);

  return {
    runtime,
    preferences,
    appearance,
    settled,
    ready: settledSubject !== undefined,
    deviceConsent,
    unsavedConsent,
    applyAnswer,
    switchSubject,
  };
}

export function useSyncedPreferences(
  { runtime, settled, applyAnswer }: PreferenceRuntimeState,
  syncRevision: number | undefined,
  telemetry: Pick<TelemetryClient, 'captureError'>,
): void {
  useEffect(() => {
    if (runtime === undefined || !settled || syncRevision === undefined) {
      return;
    }
    const shown = runtime.preferences;
    runInBackground(
      applyAnswer(() => runtime.refresh(), shown),
      (error) => {
        void telemetry.captureError(error);
      },
    );
  }, [applyAnswer, runtime, settled, syncRevision, telemetry]);
}

interface PreferenceActions {
  readonly updatePreferences: (patch: Partial<AppPreferences>) => Promise<AppPreferences>;
  readonly resetPreferenceIdentity: () => Promise<void>;
  readonly setConsent: (consent: ConsentState) => Promise<void>;
  readonly persistAppearance: (patch: Partial<AppearanceValues>) => Promise<void>;
}

export function usePreferenceActions({
  runtime,
  deviceConsent,
  applyAnswer,
  switchSubject,
}: PreferenceRuntimeState): PreferenceActions {
  const updatePreferences = useCallback(
    async (patch: Partial<AppPreferences>): Promise<AppPreferences> => {
      if (runtime === undefined) {
        throw new Error('App preferences are not ready.');
      }
      const save = () => runtime.update(patch);
      const { analyticsConsent } = patch;
      return applyAnswer(() =>
        analyticsConsent === undefined ? save() : deviceConsent.choose(analyticsConsent, save),
      );
    },
    [applyAnswer, deviceConsent, runtime],
  );

  const resetPreferenceIdentity = useCallback(() => switchSubject(null), [switchSubject]);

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
