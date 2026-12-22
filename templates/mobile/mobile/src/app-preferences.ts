import type { ConsentState } from '@baukit/analytics-core';
import { ignoreFailure } from '@baukit/async';
import type { RecordStore } from '@baukit/data-contracts';
import { normalizeLocalePreference } from '@baukit/localization-core';
import {
  type AppearanceValues,
  type ColorMode,
  createPreferenceController,
  createRepositoryPreferenceStore,
  definePreferenceRegistry,
  InMemoryPreferenceStore,
  type PreferenceController,
  type PreferenceRecordRepository,
} from '@baukit/preferences-core';

import { supportedLocales, type LocalePreference } from './localization/i18n';
import { appearanceDefinitions, defaultAppearance } from './settings/appearance';

export type ThemePreference = ColorMode;

export interface AppPreferences extends AppearanceValues {
  readonly language: LocalePreference;
  readonly analyticsConsent: ConsentState;
}

export interface AppPreferenceRecord extends AppearanceValues {
  readonly id: string;
  readonly language: LocalePreference;
  readonly analytics_consent: ConsentState;
}

type AppPreferenceRecordPatch = Partial<Omit<AppPreferenceRecord, 'id'>>;

export const defaultAppPreferences: AppPreferences = {
  ...defaultAppearance,
  language: 'system',
  analyticsConsent: 'unknown',
};

export const appPreferenceDefinitions = definePreferenceRegistry<AppPreferences>({
  ...appearanceDefinitions,
  language: {
    key: 'language',
    defaultValue: defaultAppPreferences.language,
    normalize: (value) =>
      normalizeLocalePreference({
        value,
        supported: supportedLocales,
        fallback: 'en',
      }),
    scope: 'identity',
  },
  analyticsConsent: {
    key: 'analyticsConsent',
    defaultValue: defaultAppPreferences.analyticsConsent,
    normalize: (value) => (value === 'granted' || value === 'denied' ? value : 'unknown'),
    scope: 'identity',
  },
});

class RecordPreferenceRepository implements PreferenceRecordRepository<
  string,
  AppPreferenceRecord,
  AppPreferenceRecordPatch
> {
  #lastWrite: Promise<unknown> = Promise.resolve();

  public constructor(private readonly records: RecordStore<AppPreferenceRecord>) {}

  public get(subjectId: string): Promise<AppPreferenceRecord | undefined> {
    return this.records.get(subjectId);
  }

  /** Runs one write at a time, so two changes at once do not drop each other. */
  public upsert(subjectId: string, patch: AppPreferenceRecordPatch): Promise<AppPreferenceRecord> {
    const write = this.#lastWrite.then(() => this.#merge(subjectId, patch));
    this.#lastWrite = ignoreFailure(write, 'the caller of this write gets the failure');
    return write;
  }

  async #merge(subjectId: string, patch: AppPreferenceRecordPatch): Promise<AppPreferenceRecord> {
    const current = await this.records.get(subjectId);
    const next: AppPreferenceRecord = {
      id: subjectId,
      ...defaultAppearance,
      language: defaultAppPreferences.language,
      analytics_consent: defaultAppPreferences.analyticsConsent,
      ...current,
      ...patch,
    };
    await this.records.put(next);
    return next;
  }
}

export class AppPreferenceRuntime {
  readonly #repository: RecordPreferenceRepository;
  readonly #controller: PreferenceController<AppPreferences>;

  public constructor(
    records: RecordStore<AppPreferenceRecord>,
    onVisibleChange: (values: AppPreferences) => void,
    private readonly signedOutAppearance: () => AppearanceValues = () => defaultAppearance,
  ) {
    this.#repository = new RecordPreferenceRepository(records);
    this.#controller = createPreferenceController({
      definitions: appPreferenceDefinitions,
      store: new InMemoryPreferenceStore(defaultAppPreferences),
      onVisibleChange,
    });
  }

  public get preferences(): AppPreferences {
    return this.#controller.getState().values;
  }

  public switchIdentity(subjectId: string | null): Promise<AppPreferences> {
    const store =
      subjectId === null
        ? new InMemoryPreferenceStore(defaultAppPreferences, {
            ...defaultAppPreferences,
            ...this.signedOutAppearance(),
          })
        : createRepositoryPreferenceStore({
            repository: this.#repository,
            subjectId,
            toValues: (record) => ({
              mode: record.mode,
              primary: record.primary,
              secondary: record.secondary,
              language: record.language,
              analyticsConsent: record.analytics_consent,
            }),
            toRecordPatch: ({ analyticsConsent, ...patch }) => ({
              ...patch,
              ...(analyticsConsent === undefined ? {} : { analytics_consent: analyticsConsent }),
            }),
          });
    return this.#controller.switchIdentity(store);
  }

  /** False while the preferences of a new identity are read. */
  public get ready(): boolean {
    return this.#controller.getState().status === 'ready';
  }

  /** Shows what something else wrote to the record, such as a sync. */
  public refresh(): Promise<AppPreferences> {
    return this.#controller.refresh();
  }

  public update(patch: Partial<AppPreferences>): Promise<AppPreferences> {
    return this.#controller.update(patch);
  }

  public stop(): void {
    this.#controller.stop();
  }
}
