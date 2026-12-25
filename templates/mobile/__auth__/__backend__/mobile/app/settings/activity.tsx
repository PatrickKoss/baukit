import type { ReactElement } from 'react';
import { Stack } from 'expo-router';
import { useTranslation } from 'react-i18next';

import { ActivityPage } from '../../src/activity/activity-page';

export default function ActivityRoute(): ReactElement {
  const { t } = useTranslation('activity');
  const headerOptions = { title: t('title') };
  return (
    <>
      <Stack.Screen options={headerOptions} />
      <ActivityPage />
    </>
  );
}
