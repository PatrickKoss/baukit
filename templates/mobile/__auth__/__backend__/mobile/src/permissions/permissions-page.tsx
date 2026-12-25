import { useRef, useState, type ReactElement } from 'react';
import { ScrollView, Text, View } from 'react-native';
import { useFocusEffect, useRouter } from 'expo-router';
import { useRouteHeadingFocus } from '@baukit/a11y-core';
import { useGoUp } from '@baukit/navigation/expo-router';
import { useTranslation } from 'react-i18next';

import { ActionButton } from '../action-button';
import { useApiSessionSubject } from '../api-session';
import { useAuth } from '../auth';
import { AgentsSection } from './agents-section';
import { permissionsClient } from './client';
import { LoadFailure } from './credential-list';
import { usePermissionStyles } from './styles';
import { useTexts } from './texts';
import { TokensSection } from './tokens-section';
import { useAccountLoad } from './use-account-load';

function AccountPermissions(): ReactElement {
  const { t } = useTexts();
  const { latest, retry, state } = useAccountLoad(permissionsClient.permissions);
  return (
    <>
      {state.status === 'failed' ? (
        <LoadFailure onRetry={retry} text={t('loadFailed.permissions')} />
      ) : null}
      <AgentsSection known={latest} />
      <TokensSection known={latest} />
    </>
  );
}

/**
 * Waits until the server confirmed the account. A renewed token of the same account needs a new
 * confirmation, and the page stays open meanwhile, with an open form or a new token.
 */
function ConfirmedAccount(): ReactElement {
  const { t } = useTexts();
  const styles = usePermissionStyles();
  const isConfirmed = useApiSessionSubject() !== undefined;
  const [wasConfirmed, setWasConfirmed] = useState(isConfirmed);
  if (isConfirmed && !wasConfirmed) setWasConfirmed(true);
  if (wasConfirmed) return <AccountPermissions />;
  return <Text style={styles.muted}>{t('loadingAccount')}</Text>;
}

/** The way out when a link opened the page and no screen lies below it. */
function SettingsButton(): ReactElement | null {
  const { t } = useTranslation('settings');
  const styles = usePermissionStyles();
  const goToSettings = useGoUp('/settings');
  if (useRouter().canGoBack()) return null;
  return (
    <View style={styles.actions}>
      <ActionButton label={t('menu.settings')} onPress={goToSettings} secondary />
    </View>
  );
}

/** What connected assistants and API tokens may do. The API sends people here with `manageUrl`. */
export function PermissionsPage(): ReactElement {
  const { t } = useTexts();
  const styles = usePermissionStyles();
  const { subject } = useAuth();
  const heading = useRef<Text>(null);
  useFocusEffect(useRouteHeadingFocus(heading, true));
  return (
    <ScrollView contentContainerStyle={styles.page} style={styles.screen}>
      <Text accessibilityRole="header" ref={heading} style={styles.title}>
        {t('title')}
      </Text>
      <Text style={styles.text}>{t('intro')}</Text>
      <SettingsButton />
      <ConfirmedAccount key={subject} />
    </ScrollView>
  );
}
