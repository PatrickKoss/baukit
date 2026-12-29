import type { ReactElement } from 'react';
import { ScrollView, Text, View } from 'react-native';
import { useTranslation } from 'react-i18next';
import { useSafeAreaInsets } from 'react-native-safe-area-context';
import { appearanceStateDecoration } from '@baukit/auth-native';

import { useAuth } from '../../src/auth';
import { productScreenStyles } from '../../src/screen-styles';
import { SessionUnavailable } from '../../src/session-unavailable';
import { SignInChoice } from '../../src/sign-in-choice';
import type { SignInEntry } from '../../src/sign-in-refusal';
import { useTheme } from '../../src/theme';
import { UnansweredErasure } from '../../src/unanswered-erasure';

import { PRODUCT_NAME } from '../../src/product';
{% if context.pwa and not context.web %}import { rememberSignInReturn, useReturnTo } from '../../src/web-sign-in-return';
{% endif %}
export default function SignInScreen(): ReactElement {
  const auth = useAuth();
  const { t } = useTranslation('settings');
  const insets = useSafeAreaInsets();
  const { mode, theme } = useTheme();
{% if context.pwa and not context.web %}  const readReturnTo = useReturnTo();
{% endif %}  const styles = productScreenStyles(theme);
  const signIn = (entry: SignInEntry): void => {
{% if context.pwa and not context.web %}    rememberSignInReturn(readReturnTo());
{% endif %}    void auth.signIn(mode, entry);
  };
  return (
    <View style={[styles.safeArea, { paddingTop: insets.top }]} testID="sign-in-screen">
      <ScrollView contentContainerStyle={styles.page}>
        <Text style={styles.eyebrow}>BAUKIT MOBILE</Text>
        <Text style={styles.title}>{PRODUCT_NAME}</Text>
        <Text style={styles.subtitle}>{t('signInToAccount')}</Text>

        <View style={styles.card}>
          <Text style={styles.sectionTitle}>{t('signIn')}</Text>
          {auth.signInStopped === true && auth.signInRefusal === undefined ? (
            <Text accessibilityRole="alert" accessibilityLiveRegion="polite" style={styles.error}>
              {t('signInStopped')}
            </Text>
          ) : null}
          {auth.error === undefined ? null : <Text style={styles.error}>{t(auth.error.text)}</Text>}
          {auth.announcement === undefined ? null : (
            <Text accessibilityLiveRegion="polite" style={styles.muted}>
              {t(auth.announcement.text)}
            </Text>
          )}
          {auth.finishingSignIn === true ? (
            <Text accessibilityLiveRegion="polite" style={styles.muted}>
              {t(auth.openingRegistration === true ? 'openingRegistration' : 'finishingSignIn')}
            </Text>
          ) : null}
          {auth.sessionUnavailable === true ? (
            <SessionUnavailable
              onRetry={() => auth.retrySession?.()}
              onSignIn={() => {
                signIn('login');
              }}
            />
          ) : (
            <SignInChoice
              auth={auth}
              onSignIn={signIn}
              onSignOutAndRestart={({ signOutAndRestart }) => {
                void signOutAndRestart({ stateDecoration: appearanceStateDecoration({ mode }) });
              }}
            />
          )}
          <UnansweredErasure />
        </View>
      </ScrollView>
    </View>
  );
}
