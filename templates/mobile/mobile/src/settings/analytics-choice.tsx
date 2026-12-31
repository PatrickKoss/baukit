import type { ReactElement } from 'react';
import { StyleSheet, Text, View } from 'react-native';
import { useAsyncAction } from '@baukit/async/react';
import { useTranslation } from 'react-i18next';

import { ActionButton } from '../action-button';
import { useAnalyticsConsent } from '../app-shell';
import { mutedTextStyle } from '../screen-styles';
import { useTheme, type AppTheme } from '../theme';

/** Allows or denies usage analytics. The settings show it always, Today until the first choice. */
export function AnalyticsChoice(): ReactElement {
  const {
    consent,
    loading = false,
    notice,
    onDevice = false,
    refresh,
    setConsent,
  } = useAnalyticsConsent();
  const { t } = useTranslation('settings');
  const { theme } = useTheme();
  const styles = createStyles(theme);
  const saving = useAsyncAction(setConsent);
  const unread = consent === 'unknown' && notice === 'not_saved';
  const deviceSaveFailed = onDevice && notice === 'not_saved';
  const text = mutedTextStyle(theme);
  return (
    <View style={styles.content}>
      <Text style={styles.title}>{t('analytics.title')}</Text>
      {unread ? null : (
        <Text style={text}>{t(loading ? 'analytics.loading' : `analytics.state.${consent}`)}</Text>
      )}
      {notice === undefined || deviceSaveFailed ? null : (
        <Text accessibilityLiveRegion="polite" style={text}>
          {t(`analytics.notice.${notice}`)}
        </Text>
      )}
      {notice === 'not_saved' && refresh !== undefined ? (
        <ActionButton label={t('analytics.checkAgain')} onPress={refresh} secondary />
      ) : null}
      {deviceSaveFailed || saving.state.status === 'failed' ? (
        <Text accessibilityLiveRegion="assertive" style={[text, { color: theme.color.error }]}>
          {t('saveFailed')}
        </Text>
      ) : null}
      <View style={styles.actions}>
        <ActionButton
          label={t('analytics.allow')}
          onPress={() => {
            saving.run('granted');
          }}
        />
        <ActionButton
          label={t('analytics.deny')}
          onPress={() => {
            saving.run('denied');
          }}
          secondary
        />
      </View>
    </View>
  );
}

function createStyles(theme: AppTheme) {
  return StyleSheet.create({
    content: { gap: 8 },
    title: { ...theme.font.semibold, color: theme.color.text, fontSize: 16 },
    actions: { flexDirection: 'row', gap: 8, marginTop: 8 },
  });
}
