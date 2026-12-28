import type { ReactElement } from 'react';
import { Text } from 'react-native';
import { Link } from 'expo-router';
import { useTranslation } from 'react-i18next';

import { usePermissionStyles } from './styles';
import { useTexts } from './texts';

/** The ways from the settings to the pages about assistants and API tokens and about the activity. */
export function ConnectionsSettings(): ReactElement {
  const { t } = useTexts();
  const { t: activity } = useTranslation('activity');
  const styles = usePermissionStyles();
  return (
    <>
      <Text style={styles.text}>{t('settings.text')}</Text>
      <Link accessibilityRole="link" href="/settings/permissions" style={styles.link}>
        {t('settings.link')}
      </Link>
      <Text style={styles.text}>{activity('settings.text')}</Text>
      <Link accessibilityRole="link" href="/settings/activity" style={styles.link}>
        {activity('settings.link')}
      </Link>
    </>
  );
}
