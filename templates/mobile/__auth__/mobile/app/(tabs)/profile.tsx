import type { ReactElement } from 'react';
import { ScrollView, StyleSheet, Text } from 'react-native';
import { Link } from 'expo-router';
import { useTranslation } from 'react-i18next';

import { ActionButton } from '../../src/action-button';
import { useAuth } from '../../src/auth';
import { useSignOut } from '../../src/profile-menu';
import { useTheme, type AppTheme } from '../../src/theme';

export default function ProfileScreen(): ReactElement {
  const auth = useAuth();
  const { t } = useTranslation('settings');
  const { theme } = useTheme();
  const styles = createStyles(theme);
  const { signOut, signOutFailed } = useSignOut();
  return (
    <ScrollView contentContainerStyle={styles.page} style={styles.screen}>
      <Text accessibilityRole="header" style={styles.title}>
        {t('menu.profile')}
      </Text>
      <Text style={styles.text}>{t('signedInAs', { subject: auth.subject })}</Text>
      {auth.error === undefined ? null : (
        <Text accessibilityRole="alert" style={styles.error}>
          {auth.error}
        </Text>
      )}
      <Link href="/delete-profile" accessibilityRole="link" style={styles.link}>
        {t('deleteProfile')}
      </Link>
      {signOutFailed ? (
        <Text accessibilityRole="alert" style={styles.error}>
          {t('signOutFailed')}
        </Text>
      ) : null}
      <ActionButton label={t('menu.signOut')} onPress={signOut} secondary />
    </ScrollView>
  );
}

function createStyles(theme: AppTheme) {
  return StyleSheet.create({
    screen: { flex: 1, backgroundColor: theme.color.background },
    page: { gap: theme.space.medium, padding: theme.space.large },
    title: { color: theme.color.text, fontSize: 28, fontWeight: '700' },
    text: { color: theme.color.text },
    error: { color: theme.color.error },
    link: { color: theme.color.error, paddingVertical: theme.space.small + 4 },
  });
}
