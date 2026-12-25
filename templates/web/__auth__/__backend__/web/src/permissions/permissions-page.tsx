import type { ReactElement } from 'react';

import { LoadFailure } from '../app-panels';
import type { AuthSession } from '../auth-session';
import { SignInChoice } from '../sign-in-choice';
import { AgentsSection } from './agents-section';
import { permissionsClient } from './client';
import { useTexts } from './texts';
import { TokensSection } from './tokens-section';
import { useAccountLoad } from './use-account-load';
import './permissions.css';

type PermissionsSession = Pick<
  AuthSession,
  'authenticated' | 'finishingSignIn' | 'sessionUnavailable' | 'signIn' | 'signInRefusal' | 'user'
>;

function AccountPermissions(): ReactElement {
  const { copy } = useTexts();
  const { latest, retry, state } = useAccountLoad(permissionsClient.permissions);
  return (
    <>
      {state.status === 'failed' ? (
        <LoadFailure onRetry={retry}>{copy.loadFailed.permissions}</LoadFailure>
      ) : null}
      <AgentsSection known={latest} />
      <TokensSection known={latest} />
    </>
  );
}

function PageContent({ session }: { readonly session: PermissionsSession }): ReactElement | null {
  const { copy } = useTexts();
  const { authenticated, finishingSignIn, sessionUnavailable, user } = session;
  if (authenticated && user !== undefined) return <AccountPermissions key={user.id} />;
  if (sessionUnavailable) return null;
  if (authenticated || finishingSignIn) {
    return (
      <p className="muted" role="status">
        {copy.loadingAccount}
      </p>
    );
  }
  return (
    <section className="panel">
      <p>{copy.signInPrompt}</p>
      {session.signInRefusal === undefined ? <SignInChoice session={session} /> : null}
    </section>
  );
}

/** What connected assistants and API tokens may do. The API sends people here with `manageUrl`. */
export function PermissionsPage({
  session,
}: {
  readonly session: PermissionsSession;
}): ReactElement {
  const { copy } = useTexts();
  return (
    <>
      <h1>{copy.title}</h1>
      <p className="lede">{copy.intro}</p>
      <PageContent session={session} />
    </>
  );
}
