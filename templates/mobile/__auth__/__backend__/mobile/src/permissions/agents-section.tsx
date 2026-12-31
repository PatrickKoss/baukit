import type { ReactElement } from 'react';
import { agentName, type AgentGrant, type Permission } from '@baukit/api-runtime/permissions';

import { AgentDialog } from './agent-dialog';
import { permissionsClient } from './client';
import { CredentialRow, CredentialSection, RowButton } from './credential-list';
import { ConfirmDialog, type DialogState } from './page-dialog';
import { useTexts } from './texts';
import type { AccountLoad } from './use-account-load';
import { useSection, type Section } from './use-section';

interface AgentDialogRequest {
  readonly kind: 'change' | 'revoke' | 'reconnect';
  readonly grant: AgentGrant;
}

function OpenDialog({
  request: { kind, grant },
  known,
  run,
  ...state
}: DialogState & {
  readonly request: AgentDialogRequest;
  readonly known: readonly Permission[] | undefined;
  readonly run: Section<AgentDialogRequest>['run'];
}): ReactElement | null {
  const { t } = useTexts();
  const name = agentName(grant);
  if (kind === 'change') {
    if (known === undefined) return null;
    return (
      <AgentDialog
        {...state}
        grant={grant}
        known={known}
        onSubmit={(change) => {
          run(
            () => permissionsClient.changeAgentGrant(grant.id, change),
            (saved) => t('agents.changed', { name: agentName(saved) }),
          );
        }}
      />
    );
  }
  if (kind === 'revoke') {
    return (
      <ConfirmDialog
        {...state}
        confirm={t('revoke')}
        onConfirm={() => {
          run(
            () => permissionsClient.revokeAgentGrant(grant.id),
            () => t('agents.revoked', { name }),
          );
        }}
        text={t('confirm.revokeAgentText')}
        title={t('confirm.revokeAgentTitle', { name })}
      />
    );
  }
  return (
    <ConfirmDialog
      {...state}
      confirm={t('reconnect')}
      onConfirm={() => {
        run(
          () => permissionsClient.reconnectAgentGrant(grant.id),
          () => t('agents.reconnected', { name }),
        );
      }}
      text={t('confirm.reconnectText')}
      title={t('confirm.reconnectTitle', { name })}
    />
  );
}

export function AgentsSection({
  known,
  load,
}: {
  readonly known: readonly Permission[] | undefined;
  readonly load: AccountLoad<readonly AgentGrant[]>;
}): ReactElement {
  const { t } = useTexts();
  const section = useSection<AgentDialogRequest>(load.reload);
  const { dialog, close, failure, open, run, saving } = section;
  const button = (kind: AgentDialogRequest['kind'], grant: AgentGrant): ReactElement => (
    <RowButton
      name={agentName(grant)}
      onPress={(opener) => {
        open({ kind, grant }, opener);
      }}
      text={t(kind)}
    />
  );
  return (
    <>
      <CredentialSection
        empty={t('agents.empty')}
        failed={t('loadFailed.agents')}
        load={load}
        loading={t('agents.loading')}
        row={(grant) => (
          <CredentialRow
            credential={grant}
            detail={t('agents.clientId', { id: grant.clientId })}
            key={grant.id}
            known={known}
            name={agentName(grant)}
            noPermissions={t('agents.noPermissions')}
          >
            {grant.active && known !== undefined ? button('change', grant) : null}
            {button(grant.active ? 'revoke' : 'reconnect', grant)}
          </CredentialRow>
        )}
        section={section}
        text={t('agents.text')}
        title={t('agents.title')}
      />
      {dialog === undefined ? null : (
        <OpenDialog
          failure={failure}
          known={known}
          onClose={close}
          opener={dialog.opener}
          request={dialog.request}
          run={run}
          saving={saving}
        />
      )}
    </>
  );
}
