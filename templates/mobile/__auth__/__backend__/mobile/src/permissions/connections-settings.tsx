import type { ReactElement } from 'react';
import { Text } from 'react-native';
import { useTranslation } from 'react-i18next';

import { TextLink } from '../text-link';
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
      <TextLink href="/settings/permissions" label={t('settings.link')} />
      <Text style={styles.text}>{activity('settings.text')}</Text>
      <TextLink href="/settings/activity" label={activity('settings.link')} />
    </>
  );
}
