import {
  useEffect,
  useRef,
  useState,
  type Dispatch,
  type ReactElement,
  type SetStateAction,
} from 'react';
import {
  permissionFailure,
  type ApiToken,
  type CreatedApiToken,
  type Permission,
} from '@baukit/api-runtime/permissions';

import { fillText } from '../fill-text';
import { permissionsClient } from './client';
import { CreatedToken } from './created-token';
import { CredentialRow, CredentialSection, RowButton } from './credential-list';
import { ConfirmDialog, type DialogState } from './dialog-parts';
import { useTexts, type SectionFailure } from './texts';
import { TokenDialog } from './token-dialog';
import type { AccountLoad } from './use-account-load';
import { useSection, type Section } from './use-section';

function createFailure(error: unknown): SectionFailure {
  const failure = permissionFailure(error);
  return failure.code === 'no_answer' ? { code: 'token_may_exist' } : failure;
}

type TokenDialogRequest =
  { readonly kind: 'create' } | { readonly kind: 'revoke'; readonly token: ApiToken };

function OpenDialog({
  request,
  known,
  run,
  setCreated,
  ...state
}: DialogState & {
  readonly request: TokenDialogRequest;
  readonly known: readonly Permission[] | undefined;
  readonly run: Section<TokenDialogRequest>['run'];
  readonly setCreated: Dispatch<SetStateAction<CreatedApiToken | undefined>>;
}): ReactElement | null {
  const { confirm, revoke, tokens } = useTexts().copy;
  if (request.kind === 'revoke') {
    const { id, name } = request.token;
    return (
      <ConfirmDialog
        {...state}
        confirm={revoke}
        onConfirm={() => {
          run(
            () => permissionsClient.revokeApiToken(id),
            () => {
              setCreated((current) => (current?.id === id ? undefined : current));
              return fillText(tokens.revoked, { name });
            },
          );
        }}
        text={confirm.revokeTokenText}
        title={fillText(confirm.revokeTokenTitle, { name })}
      />
    );
  }
  if (known === undefined) return null;
  return (
    <TokenDialog
      {...state}
      known={known}
      onSubmit={(token) => {
        run(
          () => permissionsClient.createApiToken(token),
          (answer) => {
            setCreated(answer);
            return undefined;
          },
          createFailure,
        );
      }}
    />
  );
}

/** The secret of a new token. It goes also when the browser keeps the left page for its Back button. */
function useCreatedToken() {
  const [created, setCreated] = useState<CreatedApiToken>();
  useEffect(() => {
    const forget = (): void => {
      setCreated(undefined);
    };
    window.addEventListener('pagehide', forget);
    return () => {
      window.removeEventListener('pagehide', forget);
    };
  }, []);
  return [created, setCreated] as const;
}

interface TokensSectionProps {
  readonly known: readonly Permission[] | undefined;
  readonly load: AccountLoad<readonly ApiToken[]>;
}

export function TokensSection({ known, load }: TokensSectionProps): ReactElement {
  const { copy } = useTexts();
  const heading = useRef<HTMLHeadingElement>(null);
  const section = useSection<TokenDialogRequest>(load.reload, heading);
  const [created, setCreated] = useCreatedToken();
  const createButton = useRef<HTMLButtonElement>(null);
  const { dialog, close, failure, open, run, saving } = section;
  return (
    <>
      <CredentialSection
        empty={copy.tokens.empty}
        failed={copy.loadFailed.tokens}
        heading={heading}
        id="tokens-title"
        load={load}
        loading={copy.tokens.loading}
        row={(token) => (
          <CredentialRow
            credential={token}
            detail={fillText(copy.tokens.prefix, { prefix: token.displayPrefix })}
            key={token.id}
            known={known}
            name={token.name}
          >
            {token.active ? (
              <RowButton
                name={token.name}
                onClick={() => {
                  open({ kind: 'revoke', token });
                }}
                text={copy.revoke}
              />
            ) : null}
          </CredentialRow>
        )}
        section={section}
        text={copy.tokens.text}
        title={copy.tokens.title}
      >
        {created === undefined ? null : (
          <CreatedToken
            created={created}
            onDone={() => {
              setCreated(undefined);
              createButton.current?.focus();
            }}
          />
        )}
        {known === undefined ? null : (
          <button
            className="action"
            onClick={() => {
              open({ kind: 'create' });
            }}
            ref={createButton}
            type="button"
          >
            {copy.form.newToken}
          </button>
        )}
      </CredentialSection>
      {dialog === undefined ? null : (
        <OpenDialog
          failure={failure}
          known={known}
          onClose={close}
          request={dialog}
          run={run}
          saving={saving}
          setCreated={setCreated}
        />
      )}
    </>
  );
}
