import type { ReactElement } from 'react';

import { LoadFailure } from '../app-panels';
import { AccountPage, type AccountPageSession } from './account-page';
import { AgentsSection } from './agents-section';
import { permissionsClient } from './client';
import { QuestionsSection } from './questions-section';
import { useTexts } from './texts';
import { TokensSection } from './tokens-section';
import { useAccountLoad } from './use-account-load';
import './permissions.css';

function AccountPermissions(): ReactElement {
  const { copy } = useTexts();
  const { latest, retry, state } = useAccountLoad(permissionsClient.permissions);
  const agents = useAccountLoad(permissionsClient.agentGrants);
  const tokens = useAccountLoad(permissionsClient.apiTokens);
  return (
    <>
      {state.status === 'failed' ? (
        <LoadFailure onRetry={retry}>{copy.loadFailed.permissions}</LoadFailure>
      ) : null}
      <QuestionsSection agents={agents.latest} tokens={tokens.latest} />
      <AgentsSection known={latest} load={agents} />
      <TokensSection known={latest} load={tokens} />
    </>
  );
}

/** What connected assistants and API tokens may do. The API sends people here with `manageUrl`. */
export function PermissionsPage({
  session,
}: {
  readonly session: AccountPageSession;
}): ReactElement {
  const { copy } = useTexts();
  return (
    <AccountPage copy={copy} session={session}>
      <AccountPermissions />
    </AccountPage>
  );
}
