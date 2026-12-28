import { useSyncExternalStore, type ReactElement } from 'react';
import type { ConsentState } from '@baukit/analytics-core';
import type { ConsentNotice } from '@baukit/api-runtime/consent';
import { COLOR_MODES, type AppearanceValues } from '@baukit/preferences-core';
import type { SettingsGroupId } from '@baukit/preferences-core/settings';

import { LoadFailure } from '../app-panels';
import { LANGUAGE_NAMES, languageChoice, useLanguage } from '../localization/language';
{% if context.backend and context.auth_enabled %}import { ConnectionsSettings } from '../permissions/connections-settings';
{% endif %}import { runtimeConfig } from '../runtime-config';
import { APP_VERSION } from '../version';
import { ACCENT_PRESETS } from './accent-presets';
import { appearance, presetColor } from './appearance';
import { ChoiceGroup } from './choice-group';
import { settingsCopy } from './copy';
import { legalLinks } from './legal-links';

type Copy = (typeof settingsCopy)[keyof typeof settingsCopy];

export interface AnalyticsSetting {
  readonly consent: ConsentState;
  readonly choose: (next: ConsentState) => void;
  readonly notice?: ConsentNotice | undefined;
  /** True until the choice of the account was read. */
  readonly loading?: boolean;
  /** Reads the choice of the account from the server again. */
  readonly refresh?: (() => void) | undefined;
}

interface SectionProps {
  readonly copy: Copy;
  readonly analytics: AnalyticsSetting;
}

interface SettingsSection {
  /** A group of the settings contract, or the app's own group with its name in `copy.groups`. */
  readonly id: SettingsGroupId;
  readonly Content: (props: SectionProps) => ReactElement;
}

/** The app's own groups go between notifications and connections. */
const SECTIONS: readonly SettingsSection[] = [
  { id: 'appearance', Content: AppearanceSettings },
  { id: 'language', Content: LanguageSettings },
{% if context.backend and context.auth_enabled %}  { id: 'connections', Content: ConnectionsSettings },
{% endif %}  { id: 'privacy', Content: AnalyticsSettings },
  { id: 'about', Content: AboutSettings },
];

export function SettingsPage({
  analytics,
}: {
  readonly analytics: AnalyticsSetting;
}): ReactElement {
  const copy = settingsCopy[useLanguage()];
  return (
    <>
      <h1>{copy.menu.settings}</h1>
      {SECTIONS.map(({ id, Content }) => (
        <section
          aria-labelledby={`settings-${id}-title`}
          className="panel"
          data-settings-group={id}
          key={id}
        >
          <h2 id={`settings-${id}-title`}>{copy.groups[id]}</h2>
          <Content analytics={analytics} copy={copy} />
        </section>
      ))}
    </>
  );
}

function AppearanceSettings({ copy }: SectionProps): ReactElement {
  const values = useSyncExternalStore(appearance.subscribe, appearance.get);
  const scheme = document.documentElement.dataset['theme'] === 'dark' ? 'dark' : 'light';
  const colors = ACCENT_PRESETS.map(({ id }) => ({
    value: id,
    label: copy.colors[id],
    color: presetColor(id, scheme),
  }));
  const change = (patch: Partial<AppearanceValues>): void => {
    appearance.set({ ...values, ...patch });
  };
  return (
    <>
      <ChoiceGroup
        choices={COLOR_MODES.map((mode) => ({ value: mode, label: copy.appearance[mode] }))}
        label={copy.appearance.mode}
        onSelect={(mode) => {
          change({ mode });
        }}
        selected={values.mode}
      />
      <ChoiceGroup
        choices={colors}
        label={copy.appearance.primaryColor}
        onSelect={(primary) => {
          change({ primary });
        }}
        selected={values.primary}
      />
      <ChoiceGroup
        choices={colors}
        label={copy.appearance.secondaryColor}
        onSelect={(secondary) => {
          change({ secondary });
        }}
        selected={values.secondary}
      />
      <p className="preview-title">{copy.appearance.preview}</p>
      <p className="preview">
        <span className="sample">{copy.appearance.primaryColor}</span>
        <span className="sample secondary">{copy.appearance.secondaryColor}</span>
      </p>
    </>
  );
}

function LanguageSettings({ copy }: SectionProps): ReactElement {
  return (
    <ChoiceGroup
      choices={[{ value: 'system', label: copy.language.system }, ...LANGUAGE_NAMES]}
      label={copy.language.language}
      onSelect={languageChoice.set}
      selected={useSyncExternalStore(languageChoice.subscribe, languageChoice.get)}
    />
  );
}

/** Undefined when the choice of the account could not be read: then only the notice is true. */
function choiceText(
  copy: Copy,
  { consent, loading, notice }: AnalyticsSetting,
): string | undefined {
  if (loading === true) return copy.analytics.loading;
  if (consent === 'unknown' && notice === 'not_saved') return undefined;
  return copy.analytics.state[consent];
}

function AnalyticsSettings({ copy, analytics }: SectionProps): ReactElement {
  const { choose, notice, refresh } = analytics;
  const text = choiceText(copy, analytics);
  return (
    <>
      {text === undefined ? null : (
        <p className="muted">
          {copy.analytics.title}: {text}
        </p>
      )}
      {notice === 'not_saved' && refresh !== undefined ? (
        <LoadFailure onRetry={refresh} retryLabel={copy.analytics.checkAgain}>
          {copy.analytics.notice[notice]}
        </LoadFailure>
      ) : null}
      {notice === undefined || (notice === 'not_saved' && refresh !== undefined) ? null : (
        <p role="status">{copy.analytics.notice[notice]}</p>
      )}
      <div className="actions">
        <button
          className="action"
          onClick={() => {
            choose('granted');
          }}
          type="button"
        >
          {copy.analytics.allow}
        </button>
        <button
          className="action secondary"
          onClick={() => {
            choose('denied');
          }}
          type="button"
        >
          {copy.analytics.deny}
        </button>
      </div>
    </>
  );
}

function AboutSettings({ copy }: SectionProps): ReactElement {
  return (
    <>
      <p>
        {copy.about.version} {APP_VERSION}
      </p>
      <ul className="legal-links">
        {legalLinks(runtimeConfig()).map(({ page, url }) => (
          <li key={page}>
            <a className="text-link" href={url}>
              {copy.about[page]}
            </a>
          </li>
        ))}
      </ul>
    </>
  );
}
