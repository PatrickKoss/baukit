import type { ReactElement } from 'react';

import { DELETE_PROFILE_HREF } from './account-deletion-link';
import { AppLink } from './app-link';
import { LoadFailure } from './app-panels';
import { authClient } from './auth';
import type { AuthSession } from './auth-session';
import { deleteProfileCopy } from './delete-profile-copy';
import { useLanguage } from './localization/language';
import { settingsCopy } from './settings/copy';

function SignedInIdentity({ session }: { readonly session: AuthSession }): ReactElement {
  const { user, localData, signInSession } = session;
  return (
    <>
      <p className="muted">
        Signed in as {user?.subject ?? 'confirming…'}; internal user ID {user?.id ?? 'confirming…'}.
        Local data: {localData.state.status}.
      </p>
      {signInSession?.organization === undefined ? null : (
        <p className="muted">Organization {signInSession.organization.id}</p>
      )}
      <AppLink className="action secondary" href={DELETE_PROFILE_HREF}>
        {deleteProfileCopy(useLanguage()).title}
      </AppLink>
    </>
  );
}

export function SignInError({
  message,
}: {
  readonly message: string | undefined;
}): ReactElement | null {
  if (message === undefined) return null;
  return (
    <p className="error" role="alert">
      {message}
    </p>
  );
}

export function SessionUnavailable({
  session,
}: {
  readonly session: AuthSession;
}): ReactElement | null {
  if (!session.sessionUnavailable) return null;
  return (
    <LoadFailure onRetry={session.retrySession}>
      Could not reach sign-in. You are still signed in.
    </LoadFailure>
  );
}

function LocalDataBlocked({
  localData: { state, retry },
}: Pick<AuthSession, 'localData'>): ReactElement | null {
  if (state.status !== 'blocked') return null;
  if (state.reason === 'initialization-failed') {
    return <LoadFailure onRetry={retry}>Could not open your local account data.</LoadFailure>;
  }
  return (
    <p className="error" role="alert">
      Local account data is blocked. Sign in again or contact support before continuing.
    </p>
  );
}

export function IdentityPanel({ session }: { readonly session: AuthSession }): ReactElement {
  return (
    <section className="panel" aria-labelledby="identity-title">
      <h2 id="identity-title">{settingsCopy[useLanguage()].menu.profile}</h2>
      <SignInError message={session.authError} />
      <SessionUnavailable session={session} />
      <LocalDataBlocked localData={session.localData} />
      {session.authenticated ? <SignedInIdentity session={session} /> : null}
      {session.authenticated || session.finishingSignIn ? null : (
        <button className="action" type="button" onClick={() => void session.signIn()}>
          Sign in with {authClient.providerLabel}
        </button>
      )}
    </section>
  );
}
