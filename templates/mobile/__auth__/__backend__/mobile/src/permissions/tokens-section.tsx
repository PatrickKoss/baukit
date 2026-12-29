import { useCallback, useRef, useState, type ReactElement } from 'react';
import type { View } from 'react-native';
import { focusAccessibilityElement } from '@baukit/a11y-core';
import type { ApiToken, CreatedApiToken, Permission } from '@baukit/api-runtime/permissions';

import { ActionButton } from '../action-button';
import { permissionsClient } from './client';
import { CreatedToken } from './created-token';
import { CredentialRow, CredentialSection, RowButton } from './credential-list';
import { ConfirmDialog, type DialogState } from './page-dialog';
import { useTexts } from './texts';
import { TokenDialog } from './token-dialog';
import { useAccountLoad } from './use-account-load';
import { usePageLeft } from './use-page-left';
import { useSection, type Section } from './use-section';

type TokenDialogRequest =
  { readonly kind: 'create' } | { readonly kind: 'revoke'; readonly token: ApiToken };

function OpenDialog({
  request,
  known,
  run,
  onCreated,
  onRevoked,
  ...state
}: DialogState & {
  readonly request: TokenDialogRequest;
  readonly known: readonly Permission[] | undefined;
  readonly run: Section<TokenDialogRequest>['run'];
  readonly onCreated: (created: CreatedApiToken) => void;
  readonly onRevoked: (id: string) => void;
}): ReactElement | null {
  const { t } = useTexts();
  if (request.kind === 'revoke') {
    const { id, name } = request.token;
    return (
      <ConfirmDialog
        {...state}
        confirm={t('revoke')}
        onConfirm={() => {
          run(
            () => permissionsClient.revokeApiToken(id),
            () => {
              onRevoked(id);
              return t('tokens.revoked', { name });
            },
          );
        }}
        text={t('confirm.revokeTokenText')}
        title={t('confirm.revokeTokenTitle', { name })}
      />
    );
  }
  return known === undefined ? null : (
    <TokenDialog
      {...state}
      known={known}
      onSubmit={(token) => {
        run(
          () => permissionsClient.createApiToken(token),
          (created) => {
            onCreated(created);
            return undefined;
          },
          true,
        );
      }}
    />
  );
}

/** The secret of the last new token. It is gone when the page closes or another one covers it. */
function useCreatedToken() {
  const [created, setCreated] = useState<CreatedApiToken>();
  const forget = useCallback(() => {
    setCreated(undefined);
  }, []);
  const isOpen = usePageLeft(forget);
  const show = (token: CreatedApiToken): void => {
    if (isOpen.current) setCreated(token);
  };
  const forgetRevoked = (id: string): void => {
    setCreated((current) => (current?.id === id ? undefined : current));
  };
  return { created, show, forget, forgetRevoked };
}

export function TokensSection({
  known,
}: {
  readonly known: readonly Permission[] | undefined;
}): ReactElement {
  const { t } = useTexts();
  const load = useAccountLoad(permissionsClient.apiTokens);
  const section = useSection<TokenDialogRequest>(load.reload);
  const { created, show, forget, forgetRevoked } = useCreatedToken();
  const createButton = useRef<View>(null);
  const { dialog, close, failure, open, run, saving } = section;

  return (
    <>
      <CredentialSection
        empty={t('tokens.empty')}
        failed={t('loadFailed.tokens')}
        load={load}
        loading={t('tokens.loading')}
        row={(token) => (
          <CredentialRow
            credential={token}
            detail={t('tokens.prefix', { prefix: token.displayPrefix })}
            key={token.id}
            known={known}
            name={token.name}
          >
            {token.active ? (
              <RowButton
                name={token.name}
                onPress={(opener) => {
                  open({ kind: 'revoke', token }, opener);
                }}
                text={t('revoke')}
              />
            ) : null}
          </CredentialRow>
        )}
        section={section}
        text={t('tokens.text')}
        title={t('tokens.title')}
      >
        {created === undefined ? null : (
          <CreatedToken
            created={created}
            onDone={() => {
              forget();
              focusAccessibilityElement(createButton);
            }}
          />
        )}
        {known === undefined ? null : (
          <ActionButton
            buttonRef={createButton}
            label={t('form.newToken')}
            onPress={() => {
              open({ kind: 'create' }, createButton);
            }}
          />
        )}
      </CredentialSection>
      {dialog === undefined ? null : (
        <OpenDialog
          failure={failure}
          known={known}
          onClose={close}
          onCreated={show}
          onRevoked={forgetRevoked}
          opener={dialog.opener}
          request={dialog.request}
          run={run}
          saving={saving}
        />
      )}
    </>
  );
}
