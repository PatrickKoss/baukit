import { Fragment, type ReactElement, type ReactNode } from 'react';

import type { AuthSession } from '../auth-session';
import { SignInChoice } from '../sign-in-choice';
import { useTexts } from './texts';

export type AccountPageSession = Pick<
  AuthSession,
  'authenticated' | 'finishingSignIn' | 'sessionUnavailable' | 'signIn' | 'signInRefusal' | 'user'
>;

interface AccountPageProps {
  readonly session: AccountPageSession;
  readonly copy: {
    readonly title: string;
    readonly intro: string;
    readonly signInPrompt: string;
  };
  readonly children: ReactNode;
}

function PageContent({ session, copy, children }: AccountPageProps): ReactNode {
  const { loadingAccount } = useTexts().copy;
  const { authenticated, finishingSignIn, sessionUnavailable, user } = session;
  if (authenticated && user !== undefined) return <Fragment key={user.id}>{children}</Fragment>;
  if (sessionUnavailable) return null;
  if (authenticated || finishingSignIn) {
    return (
      <p className="muted" role="status">
        {loadingAccount}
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

/** A page of the signed-in account. Another account starts it anew, so it shows nothing of the first. */
export function AccountPage(props: AccountPageProps): ReactElement {
  return (
    <>
      <h1>{props.copy.title}</h1>
      <p className="lede">{props.copy.intro}</p>
      <PageContent {...props} />
    </>
  );
}
