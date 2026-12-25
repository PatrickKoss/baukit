import type { ReactElement } from 'react';
import { Text } from 'react-native';
import { useTranslation } from 'react-i18next';

import { ActionButton } from './action-button';
import type { ProductAuth } from './auth';
import { SIGN_IN } from './product';
import { productScreenStyles } from './screen-styles';
import type { SignInEntry, SignInRefusal } from './sign-in-refusal';
import { useTheme } from './theme';

interface SignInChoiceProps {
  readonly auth: Pick<ProductAuth, 'providerLabel' | 'ready' | 'signInRefusal'>;
  readonly onSignIn: (entry: SignInEntry) => void;
  readonly onSignOutAndRestart: (refusal: SignInRefusal) => void;
}

function RefusedSignIn({
  refusal,
  onSignIn,
  onSignOutAndRestart,
}: Omit<SignInChoiceProps, 'auth'> & { readonly refusal: SignInRefusal }): ReactElement {
  const { t } = useTranslation('settings');
  const styles = productScreenStyles(useTheme().theme);
  const { reason, entryAfterSignOut, signingOut, signOutFailed } = refusal;
  const isSignedIn = reason === 'already_signed_in';
  return (
    <>
      <Text accessibilityRole="alert" accessibilityLiveRegion="polite" style={styles.error}>
        {isSignedIn
          ? t(`signInRefusal.already_signed_in.${entryAfterSignOut}`)
          : t(`signInRefusal.${reason}`)}
      </Text>
      {signOutFailed ? (
        <Text accessibilityRole="alert" accessibilityLiveRegion="polite" style={styles.error}>
          {t('signInRefusal.signOutFailed')}
        </Text>
      ) : null}
      <ActionButton
        disabled={signingOut}
        label={t(isSignedIn ? 'signInRefusal.continue' : 'signInRefusal.signInAgain')}
        onPress={() => {
          onSignIn('login');
        }}
      />
      <ActionButton
        disabled={signingOut}
        label={t(`signInRefusal.signOutFirst.${entryAfterSignOut}`)}
        onPress={() => {
          onSignOutAndRestart(refusal);
        }}
        secondary
      />
    </>
  );
}

/** The buttons of a person who is not signed in, or the notice about a refused sign-in with its two ways on. */
export function SignInChoice({
  auth,
  onSignIn,
  onSignOutAndRestart,
}: SignInChoiceProps): ReactElement {
  const { t } = useTranslation('settings');
  if (auth.ready && auth.signInRefusal !== undefined) {
    return (
      <RefusedSignIn
        refusal={auth.signInRefusal}
        onSignIn={onSignIn}
        onSignOutAndRestart={onSignOutAndRestart}
      />
    );
  }
  return (
    <>
      <ActionButton
        disabled={!auth.ready}
        label={
          auth.ready ? t('signInWith', { provider: auth.providerLabel }) : t('preparingSignIn')
        }
        onPress={() => {
          onSignIn('login');
        }}
      />
      {SIGN_IN.openRegistration ? (
        <ActionButton
          disabled={!auth.ready}
          label={t('createAccount')}
          onPress={() => {
            onSignIn('register');
          }}
          secondary
        />
      ) : null}
    </>
  );
}
