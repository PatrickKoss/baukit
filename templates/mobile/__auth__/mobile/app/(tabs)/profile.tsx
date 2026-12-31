import type { ReactElement } from 'react';
import { ScrollView, StyleSheet, Text } from 'react-native';
import { useTranslation } from 'react-i18next';

import { ActionButton } from '../../src/action-button';
import { useAuth } from '../../src/auth';
import { useSignOut } from '../../src/profile-menu';
import { titledScreenStyles } from '../../src/screen-styles';
import { TextLink } from '../../src/text-link';
import { useTheme, type AppTheme } from '../../src/theme';

export default function ProfileScreen(): ReactElement {
  const auth = useAuth();
  const { t } = useTranslation('settings');
  const { theme } = useTheme();
  const styles = createStyles(theme);
  const { signOut, signOutFailed, signingOut } = useSignOut();
  return (
    <ScrollView contentContainerStyle={styles.page} style={styles.screen}>
      <Text accessibilityRole="header" style={styles.title}>
        {t('menu.profile')}
      </Text>
      <Text style={styles.text}>{t('signedInAs', { subject: auth.subject })}</Text>
      {auth.error === undefined || signOutFailed ? null : (
        <Text accessibilityRole="alert" style={styles.error}>
          {t(auth.error.text)}
        </Text>
      )}
      <TextLink danger href="/delete-profile" label={t('deleteProfile')} />
      {signOutFailed ? (
        <Text accessibilityRole="alert" style={styles.error}>
          {t('signOutFailed')}
        </Text>
      ) : null}
      <ActionButton
        label={signingOut ? t('signingOut') : t('menu.signOut')}
        onPress={signOut}
        disabled={signingOut}
        secondary
      />
    </ScrollView>
  );
}

function createStyles(theme: AppTheme) {
  return {
    ...titledScreenStyles(theme),
    ...StyleSheet.create({ error: { ...theme.font.regular, color: theme.color.error } }),
  };
}
