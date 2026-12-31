import { useRef, useState, type ReactElement, type ReactNode } from 'react';
import { Platform, ScrollView, Text, View } from 'react-native';
import { useFocusEffect, useRouter } from 'expo-router';
import { useRouteHeadingFocus } from '@baukit/a11y-core';
import { keyboardAwareScrollProps, KeyboardAwareView } from '@baukit/a11y-core/native';
import { useGoUp } from '@baukit/navigation/expo-router';
import { useTranslation } from 'react-i18next';
import { useSafeAreaInsets } from 'react-native-safe-area-context';

import { ActionButton } from '../action-button';
import { useApiSessionSubject } from '../api-session';
import { useAuth } from '../auth';
import { usePermissionStyles } from './styles';
import { useTexts } from './texts';

const routeHeadingFocusProps = Platform.OS === 'web' ? { tabIndex: -1 } : {};

/**
 * Waits until the server confirmed the account. A renewed token of the same account needs a new
 * confirmation, and the page stays open meanwhile, with an open form or a new token.
 */
function ConfirmedAccount({ children }: { readonly children: ReactNode }): ReactNode {
  const { t } = useTexts();
  const styles = usePermissionStyles();
  const isConfirmed = useApiSessionSubject() !== undefined;
  const [wasConfirmed, setWasConfirmed] = useState(isConfirmed);
  if (isConfirmed && !wasConfirmed) setWasConfirmed(true);
  if (wasConfirmed) return children;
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

/** A page below the settings with data of one account. Another account starts it anew. */
export function AccountPage({
  title,
  intro,
  children,
}: {
  readonly title: string;
  readonly intro: string;
  readonly children: ReactNode;
}): ReactElement {
  const styles = usePermissionStyles();
  const { bottom } = useSafeAreaInsets();
  const { subject } = useAuth();
  const heading = useRef<Text>(null);
  useFocusEffect(useRouteHeadingFocus(heading, true));
  return (
    <KeyboardAwareView style={[styles.screen, { paddingBottom: bottom }]} testID="account-page">
      <ScrollView
        {...keyboardAwareScrollProps}
        contentContainerStyle={styles.page}
        testID="account-page-scroll"
      >
        <Text
          accessibilityRole="header"
          ref={heading}
          style={styles.title}
          {...routeHeadingFocusProps}
        >
          {title}
        </Text>
        <Text style={styles.text}>{intro}</Text>
        <SettingsButton />
        <ConfirmedAccount key={subject}>{children}</ConfirmedAccount>
      </ScrollView>
    </KeyboardAwareView>
  );
}
