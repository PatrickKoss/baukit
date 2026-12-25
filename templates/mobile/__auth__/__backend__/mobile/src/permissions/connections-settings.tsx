import type { ReactElement } from 'react';
import { Text } from 'react-native';
import { Link } from 'expo-router';

import { usePermissionStyles } from './styles';
import { useTexts } from './texts';

/** The way from the settings to the page about assistants and API tokens. */
export function ConnectionsSettings(): ReactElement {
  const { t } = useTexts();
  const styles = usePermissionStyles();
  return (
    <>
      <Text style={styles.text}>{t('settings.text')}</Text>
      <Link accessibilityRole="link" href="/settings/permissions" style={styles.link}>
        {t('settings.link')}
      </Link>
    </>
  );
}
