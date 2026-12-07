{% raw %}import type { ReactElement } from 'react';
import { StyleSheet, Text, View } from 'react-native';
import { useAsyncAction } from '@baukit/async/react';
import { Link } from 'expo-router';
import { useTranslation } from 'react-i18next';
import { useAuth } from '../../src/auth';
import { useTheme } from '../../src/theme';
import { ActionButton } from '../../src/action-button';
import { useAppPreferences } from '../../src/app-shell';
import { signOutWithPreferenceReset } from '../../src/preference-sign-out';

export default function ProfileScreen(): ReactElement {
  const auth = useAuth();
  const { t } = useTranslation('home');
  const { theme } = useTheme();
  const { resetPreferenceIdentity } = useAppPreferences();
  const signOut = useAsyncAction(() =>
    signOutWithPreferenceReset({ resetPreferenceIdentity, signOut: auth.signOut }),
  );
  return (
    <View
      style={[
        styles.screen,
        {
          backgroundColor: theme.color.background,
          padding: theme.space.medium,
        },
      ]}
    >
      <Text accessibilityRole="header" style={{ color: theme.color.text }}>
        Profile
      </Text>
      <Text style={{ color: theme.color.text }}>Signed in as {auth.subject}.</Text>
      {auth.error === undefined ? null : (
        <Text accessibilityRole="alert" style={{ color: theme.color.error }}>
          {auth.error}
        </Text>
      )}
      {signOut.state.status === 'failed' ? (
        <Text accessibilityRole="alert" style={{ color: theme.color.error }}>
          Could not sign out.
        </Text>
      ) : null}
      <ActionButton
        label="Sign out"
        onPress={() => {
          signOut.run();
        }}
      />
      <Link href="/delete-profile" accessibilityRole="link" style={{ color: theme.color.text }}>
        {t('erasure.title')}
      </Link>
    </View>
  );
}
const styles = StyleSheet.create({ screen: { flex: 1, gap: 16 } });
{% endraw -%}
