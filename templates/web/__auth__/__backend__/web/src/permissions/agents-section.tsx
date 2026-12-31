import { useRef, type ReactElement } from 'react';
import { agentName, type AgentGrant, type Permission } from '@baukit/api-runtime/permissions';

import { fillText } from '../fill-text';
import { AgentDialog } from './agent-dialog';
import { permissionsClient } from './client';
import { CredentialRow, CredentialSection, RowButton } from './credential-list';
import { ConfirmDialog, type DialogState } from './dialog-parts';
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
  const { copy } = useTexts();
  const name = agentName(grant);
  const { confirm, agents } = copy;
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
            (saved) => fillText(agents.changed, { name: agentName(saved) }),
          );
        }}
      />
    );
  }
  if (kind === 'revoke') {
    return (
      <ConfirmDialog
        {...state}
        confirm={copy.revoke}
        onConfirm={() => {
          run(
            () => permissionsClient.revokeAgentGrant(grant.id),
            () => fillText(agents.revoked, { name }),
          );
        }}
        text={confirm.revokeAgentText}
        title={fillText(confirm.revokeAgentTitle, { name })}
      />
    );
  }
  return (
    <ConfirmDialog
      {...state}
      confirm={copy.reconnect}
      onConfirm={() => {
        run(
          () => permissionsClient.reconnectAgentGrant(grant.id),
          () => fillText(agents.reconnected, { name }),
        );
      }}
      text={confirm.reconnectText}
      title={fillText(confirm.reconnectTitle, { name })}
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
  const { copy } = useTexts();
  const heading = useRef<HTMLHeadingElement>(null);
  const section = useSection<AgentDialogRequest>(load.reload, heading);
  const { dialog, close, failure, open, run, saving } = section;
  const button = (kind: AgentDialogRequest['kind'], grant: AgentGrant): ReactElement => (
    <RowButton
      name={agentName(grant)}
      onClick={() => {
        open({ kind, grant });
      }}
      text={copy[kind]}
    />
  );
  return (
    <>
      <CredentialSection
        empty={copy.agents.empty}
        failed={copy.loadFailed.agents}
        heading={heading}
        id="agents-title"
        load={load}
        loading={copy.agents.loading}
        row={(grant) => (
          <CredentialRow
            credential={grant}
            detail={fillText(copy.agents.clientId, { id: grant.clientId })}
            key={grant.id}
            known={known}
            name={agentName(grant)}
            noPermissions={copy.agents.noPermissions}
          >
            {grant.active && known !== undefined ? button('change', grant) : null}
            {button(grant.active ? 'revoke' : 'reconnect', grant)}
          </CredentialRow>
        )}
        section={section}
        text={copy.agents.text}
        title={copy.agents.title}
      />
      {dialog === undefined ? null : (
        <OpenDialog
          failure={failure}
          known={known}
          onClose={close}
          request={dialog}
          run={run}
          saving={saving}
        />
      )}
    </>
  );
}
