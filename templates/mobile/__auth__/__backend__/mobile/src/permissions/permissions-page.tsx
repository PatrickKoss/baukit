import type { ReactElement } from 'react';

import { AccountPage } from './account-page';
import { AgentsSection } from './agents-section';
import { permissionsClient } from './client';
import { LoadFailure } from './credential-list';
import { useTexts } from './texts';
import { TokensSection } from './tokens-section';
import { useAccountLoad } from './use-account-load';

function AccountPermissions(): ReactElement {
  const { t } = useTexts();
  const { latest, retry, state } = useAccountLoad(permissionsClient.permissions);
  return (
    <>
      {state.status === 'failed' ? (
        <LoadFailure onRetry={retry} text={t('loadFailed.permissions')} />
      ) : null}
      <AgentsSection known={latest} />
      <TokensSection known={latest} />
    </>
  );
}

/** What connected assistants and API tokens may do. The API sends people here with `manageUrl`. */
export function PermissionsPage(): ReactElement {
  const { t } = useTexts();
  return (
    <AccountPage intro={t('intro')} title={t('title')}>
      <AccountPermissions />
    </AccountPage>
  );
}
