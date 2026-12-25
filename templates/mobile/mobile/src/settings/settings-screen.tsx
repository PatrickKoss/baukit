import type { ReactElement } from 'react';
import { ScrollView, StyleSheet, Text, View } from 'react-native';
import Constants from 'expo-constants';
import { Link } from 'expo-router';
import { COLOR_MODES } from '@baukit/preferences-core';
import type { SettingsGroupId } from '@baukit/preferences-core/settings';
import { useTranslation } from 'react-i18next';

import { useAppPreferences } from '../app-shell';
import { APP_VERSION } from '../app-version';
import type { LocalePreference } from '../localization/i18n';
{% if context.backend and context.auth_enabled %}import { ConnectionsSettings } from '../permissions/connections-settings';
{% endif %}import { titledScreenStyles } from '../screen-styles';
import { useTheme, type AppTheme } from '../theme';
import { AnalyticsChoice } from './analytics-choice';
import { ACCENT_PRESETS } from './accent-presets';
import { presetColor } from './appearance';
import { ChoiceGroup } from './choice-group';
import { parseLegalLinks } from './legal-links';

const LANGUAGE_NAMES = [
  { value: 'en', label: 'English' },
  { value: 'de', label: 'Deutsch' },
] as const;

interface SettingsSection {
  /** A group of the settings contract, or the app's own group with its name in `groups`. */
  readonly id: SettingsGroupId;
  readonly Content: () => ReactElement;
}

/** The app's own groups go between notifications and connections. */
const SECTIONS: readonly SettingsSection[] = [
  { id: 'appearance', Content: AppearanceSettings },
  { id: 'language', Content: LanguageSettings },
{% if context.backend and context.auth_enabled %}  { id: 'connections', Content: ConnectionsSettings },
{% endif %}  { id: 'privacy', Content: AnalyticsChoice },
  { id: 'about', Content: AboutSettings },
];

export function SettingsScreen(): ReactElement {
  const { t } = useTranslation('settings');
  const { theme } = useTheme();
  const styles = createStyles(theme);
  return (
    <ScrollView contentContainerStyle={styles.page} style={styles.screen}>
      <Text accessibilityRole="header" style={styles.title}>
        {t('menu.settings')}
      </Text>
      {SECTIONS.map(({ id, Content }) => (
        <View key={id} style={styles.group} testID={`settings-${id}`}>
          <Text accessibilityRole="header" style={styles.groupTitle}>
            {t(`groups.${id}`)}
          </Text>
          <Content />
        </View>
      ))}
    </ScrollView>
  );
}

function AppearanceSettings(): ReactElement {
  const { t } = useTranslation('settings');
  const { appearance, resolvedScheme, setAppearance } = useTheme();
  const colors = ACCENT_PRESETS.map(({ id }) => ({
    value: id,
    label: t(`colors.${id}`),
    color: presetColor(id, resolvedScheme),
  }));
  return (
    <>
      <ChoiceGroup
        choices={COLOR_MODES.map((mode) => ({ value: mode, label: t(`appearance.${mode}`) }))}
        label={t('appearance.mode')}
        onSelect={(mode) => setAppearance({ mode })}
        selected={appearance.mode}
      />
      <ChoiceGroup
        choices={colors}
        label={t('appearance.primaryColor')}
        onSelect={(primary) => setAppearance({ primary })}
        selected={appearance.primary}
      />
      <ChoiceGroup
        choices={colors}
        label={t('appearance.secondaryColor')}
        onSelect={(secondary) => setAppearance({ secondary })}
        selected={appearance.secondary}
      />
      <AppearancePreview />
    </>
  );
}

function AppearancePreview(): ReactElement {
  const { t } = useTranslation('settings');
  const { theme } = useTheme();
  const styles = createStyles(theme);
  return (
    <View style={styles.preview}>
      <Text style={styles.previewTitle}>{t('appearance.preview')}</Text>
      <Text style={[styles.sample, styles.primarySample]}>{t('appearance.primaryColor')}</Text>
      <Text style={[styles.sample, styles.secondarySample]}>{t('appearance.secondaryColor')}</Text>
    </View>
  );
}

function LanguageSettings(): ReactElement {
  const { t } = useTranslation('settings');
  const { preferences, updatePreferences } = useAppPreferences();
  return (
    <ChoiceGroup<LocalePreference>
      choices={[{ value: 'system', label: t('language.system') }, ...LANGUAGE_NAMES]}
      label={t('language.language')}
      onSelect={async (language) => {
        await updatePreferences({ language });
      }}
      selected={preferences.language}
    />
  );
}

function AboutSettings(): ReactElement {
  const { t } = useTranslation('settings');
  const { theme } = useTheme();
  const styles = createStyles(theme);
  return (
    <>
      <Text style={styles.text}>
        {t('about.version')} {APP_VERSION}
      </Text>
      {parseLegalLinks(Constants.expoConfig?.extra?.['legal']).map(({ page, url }) => (
        <Link accessibilityRole="link" href={url} key={page} style={styles.link}>
          {t(`about.${page}`)}
        </Link>
      ))}
    </>
  );
}

function createStyles(theme: AppTheme) {
  return {
    ...titledScreenStyles(theme),
    ...StyleSheet.create({
      group: {
        gap: theme.space.medium,
        padding: theme.space.medium,
        borderColor: theme.color.border,
        borderRadius: theme.radius.card,
        borderWidth: 1,
      },
      groupTitle: { color: theme.color.text, fontSize: 18, fontWeight: '700' },
      link: { color: theme.color.accentText, paddingVertical: theme.space.small + 4 },
      preview: {
        gap: theme.space.small,
        padding: theme.space.medium,
        backgroundColor: theme.color.surface,
        borderRadius: theme.radius.card,
      },
      previewTitle: { color: theme.color.accentText, fontWeight: '700' },
      sample: {
        borderRadius: theme.radius.button,
        overflow: 'hidden',
        padding: theme.space.small,
      },
      primarySample: { backgroundColor: theme.color.accent, color: theme.color.onAccent },
      secondarySample: { backgroundColor: theme.color.secondary, color: theme.color.onSecondary },
    }),
  };
}
