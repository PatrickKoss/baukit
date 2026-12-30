import type { ReactElement } from 'react';
import { Stack } from 'expo-router';

import { PermissionsPage } from '../../src/permissions/permissions-page';
import { useTexts } from '../../src/permissions/texts';

export default function PermissionsRoute(): ReactElement {
  const { t } = useTexts();
  const headerOptions = { title: t('title') };
  return (
    <>
      <Stack.Screen options={headerOptions} />
      <PermissionsPage />
    </>
  );
}
