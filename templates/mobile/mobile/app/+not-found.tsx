import type { ReactElement } from 'react';
import { Stack } from 'expo-router';
import { ScrollView, Text } from 'react-native';
import { useTranslation } from 'react-i18next';
import { useGoUp } from '@baukit/navigation/expo-router';

import { ActionButton } from '../src/action-button';
{% if context.auth_enabled %}import { useAuth } from '../src/auth';
{% endif %}import { titledScreenStyles } from '../src/screen-styles';
import { useTheme } from '../src/theme';

/** Opens for an address that no other file in `app/` answers, signed in or not. */
export default function NotFoundScreen(): ReactElement {
  const { t } = useTranslation('navigation');
  const { theme } = useTheme();
{% if context.auth_enabled %}  const signedIn = useAuth().accessToken !== undefined;
  const openStart = useGoUp(signedIn ? '/' : '/sign-in');
{% else %}  const openStart = useGoUp('/');
{% endif %}  const styles = titledScreenStyles(theme);
  const options = { title: t('notFound') };
  return (
    <ScrollView style={styles.screen} contentContainerStyle={styles.page}>
      <Stack.Screen options={options} />
      <Text accessibilityRole="header" style={styles.title}>
        {t('notFound')}
      </Text>
      <Text style={styles.text}>{t('notFoundDetail')}</Text>
      <ActionButton label={t('openStart')} onPress={openStart} />
    </ScrollView>
  );
}
