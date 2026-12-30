import type { ReactElement } from 'react';

import { DELETE_PROFILE_HREF } from './account-deletion-link';
import { AppLink } from './app-link';
import { LoadFailure } from './app-panels';
import type { AuthSession } from './auth-session';
import { deleteProfileCopy } from './delete-profile-copy';
import { fillText } from './fill-text';
import { useCatalog } from './localization/catalog';
import { useLanguage } from './localization/language';
import type { AuthError } from './session-failure';
import { settingsCopy } from './settings/copy';
import { SignInChoice } from './sign-in-choice';
import { UnansweredErasure } from './unanswered-erasure';

function SignedInIdentity({ session }: { readonly session: AuthSession }): ReactElement {
  const { user, localData, signInSession } = session;
  const copy = useCatalog().account;
  return (
    <>
      <p className="muted">
        {fillText(copy.signedInAs, {
          subject: user?.subject ?? copy.confirming,
          id: user?.id ?? copy.confirming,
        })}{' '}
        {copy.localData[localData.state.status]}
      </p>
      {signInSession?.organization === undefined ? null : (
        <p className="muted">
          {fillText(copy.organization, { id: signInSession.organization.id })}
        </p>
      )}
      <AppLink className="action secondary" href={DELETE_PROFILE_HREF}>
        {deleteProfileCopy(useLanguage()).title}
      </AppLink>
    </>
  );
}

export function SignInError({
  error,
}: {
  readonly error: AuthError | undefined;
}): ReactElement | null {
  const copy = settingsCopy[useLanguage()];
  if (error === undefined) return null;
  return (
    <p className="error" role="alert">
      {copy[error.text]}
    </p>
  );
}

export function SessionUnavailable({
  session,
}: {
  readonly session: AuthSession;
}): ReactElement | null {
  const { unreachable } = useCatalog().account;
  if (!session.sessionUnavailable) return null;
  return <LoadFailure onRetry={session.retrySession}>{unreachable}</LoadFailure>;
}

function LocalDataBlocked({
  localData: { state, retry },
}: Pick<AuthSession, 'localData'>): ReactElement | null {
  const copy = useCatalog().account;
  if (state.status !== 'blocked') return null;
  if (state.reason === 'initialization-failed' || state.reason === 'unfinished-erasure-failed') {
    return <LoadFailure onRetry={retry}>{copy.localDataNotOpened}</LoadFailure>;
  }
  return (
    <p className="error" role="alert">
      {copy.localDataBlocked}
    </p>
  );
}

export function IdentityPanel({ session }: { readonly session: AuthSession }): ReactElement {
  return (
    <section className="panel" aria-labelledby="identity-title">
      <h2 id="identity-title">{settingsCopy[useLanguage()].menu.profile}</h2>
      <SignInError error={session.authError} />
      <SessionUnavailable session={session} />
      <LocalDataBlocked localData={session.localData} />
      {session.authenticated ? <SignedInIdentity session={session} /> : null}
      <SignInChoice session={session} />
      <UnansweredErasure session={session} />
    </section>
  );
}
