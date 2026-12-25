import type { ReactElement } from 'react';

import { authClient } from './auth';
import type { AuthSession } from './auth-session';
import { fillText } from './fill-text';
import { useCatalog } from './localization/catalog';
import { useLanguage } from './localization/language';
import { SIGN_IN } from './product';
import { settingsCopy } from './settings/copy';
import type { SignInRefusal } from './sign-in-refusal';

type SignInSession = Pick<
  AuthSession,
  'authenticated' | 'finishingSignIn' | 'signIn' | 'signInRefusal'
>;

function refusalText(
  copy: (typeof settingsCopy)[keyof typeof settingsCopy]['signInRefusal'],
  { reason, entryAfterSignOut }: SignInRefusal,
): string {
  return reason === 'already_signed_in' ? copy.already_signed_in[entryAfterSignOut] : copy[reason];
}

function RefusedSignIn({
  refusal,
  signIn,
}: {
  readonly refusal: SignInRefusal;
  readonly signIn: AuthSession['signIn'];
}): ReactElement {
  const copy = settingsCopy[useLanguage()].signInRefusal;
  return (
    <>
      <p className="error" role="alert">
        {refusalText(copy, refusal)}
      </p>
      {refusal.signOutFailed ? (
        <p className="error" role="alert">
          {copy.signOutFailed}
        </p>
      ) : null}
      <button
        className="action"
        type="button"
        disabled={refusal.signingOut}
        onClick={() => void signIn()}
      >
        {refusal.reason === 'already_signed_in' ? copy.continue : copy.signInAgain}
      </button>
      <button
        className="action secondary"
        type="button"
        disabled={refusal.signingOut}
        onClick={refusal.signOutAndRestart}
      >
        {copy.signOutFirst[refusal.entryAfterSignOut]}
      </button>
    </>
  );
}

/** The notice about a refused sign-in with its two ways on, while nobody is signed in. */
export function SignInRefusalNotice({
  session,
}: {
  readonly session: SignInSession;
}): ReactElement | null {
  const { authenticated, finishingSignIn, signIn, signInRefusal } = session;
  if (authenticated || finishingSignIn || signInRefusal === undefined) return null;
  return <RefusedSignIn refusal={signInRefusal} signIn={signIn} />;
}

/** The buttons of a person who is not signed in. */
export function SignInChoice({
  session,
}: {
  readonly session: SignInSession;
}): ReactElement | null {
  const copy = settingsCopy[useLanguage()];
  const { signInWith } = useCatalog().account;
  const { authenticated, finishingSignIn, signIn, signInRefusal } = session;
  if (authenticated || finishingSignIn) return null;
  if (signInRefusal !== undefined) return <SignInRefusalNotice session={session} />;
  return (
    <>
      <button className="action" type="button" onClick={() => void signIn()}>
        {fillText(signInWith, { provider: authClient.providerLabel })}
      </button>
      {SIGN_IN.openRegistration ? (
        <button
          className="action secondary"
          type="button"
          onClick={() => void signIn({ entry: 'register' })}
        >
          {copy.createAccount}
        </button>
      ) : null}
    </>
  );
}
