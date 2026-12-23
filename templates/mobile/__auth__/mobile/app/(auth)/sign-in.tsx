import type { ReactElement } from 'react';
import { ScrollView, Text, View } from 'react-native';
import { useTranslation } from 'react-i18next';
import { useSafeAreaInsets } from 'react-native-safe-area-context';
{% if context.pwa and not context.web %}import { useGlobalSearchParams } from 'expo-router';
{% endif %}
import { ActionButton } from '../../src/action-button';
import { useAuth } from '../../src/auth';
import { productScreenStyles } from '../../src/screen-styles';
import { useTheme } from '../../src/theme';

import { PRODUCT_NAME } from '../../src/product';
{% if context.pwa and not context.web %}import { rememberSignInReturn } from '../../src/web-sign-in-return';
{% endif %}
export default function SignInScreen(): ReactElement {
  const auth = useAuth();
  const { t } = useTranslation('settings');
  const insets = useSafeAreaInsets();
  const { mode, theme } = useTheme();
{% if context.pwa and not context.web %}  const { returnTo } = useGlobalSearchParams();
{% endif %}  const styles = productScreenStyles(theme);
  return (
    <View style={[styles.safeArea, { paddingTop: insets.top }]} testID="sign-in-screen">
      <ScrollView contentContainerStyle={styles.page}>
        <Text style={styles.eyebrow}>BAUKIT MOBILE</Text>
        <Text style={styles.title}>{PRODUCT_NAME}</Text>
        <Text style={styles.subtitle}>Sign in to your account.</Text>

        <View style={styles.card}>
          <Text style={styles.sectionTitle}>Sign in</Text>
          {auth.signInStopped === true ? (
            <Text accessibilityRole="alert" accessibilityLiveRegion="polite" style={styles.error}>
              {t('signInStopped')}
            </Text>
          ) : null}
          {auth.error === undefined ? null : <Text style={styles.error}>{auth.error}</Text>}
          {auth.announcement === undefined ? null : (
            <Text accessibilityLiveRegion="polite" style={styles.muted}>
              {auth.announcement}
            </Text>
          )}
          {auth.finishingSignIn === true ? (
            <Text accessibilityLiveRegion="polite" style={styles.muted}>
              {t('finishingSignIn')}
            </Text>
          ) : null}
          <ActionButton
            disabled={!auth.ready}
            label={auth.ready ? `Sign in with ${auth.providerLabel}` : 'Preparing sign in...'}
{% if context.pwa and not context.web %}            onPress={() => {
              rememberSignInReturn(returnTo);
              void auth.signIn(mode);
            }}
{% else %}            onPress={() => void auth.signIn(mode)}
{% endif %}          />
        </View>
      </ScrollView>
    </View>
  );
}
