import type { ReactElement } from 'react';
import { StyleSheet, Text, View } from 'react-native';
import { isAccountChangedError } from '@baukit/api-runtime';
import { isPersistenceIdentityMismatchError } from '@baukit/data-contracts';
import { useTranslation } from 'react-i18next';

import { ActionButton } from './action-button';
import { useTheme, type AppTheme } from './theme';

function failureMessage(error: Error): 'accountChanged' | 'accountMismatch' | 'profileFailed' {
  if (isAccountChangedError(error)) return 'accountChanged';
  return isPersistenceIdentityMismatchError(error) ? 'accountMismatch' : 'profileFailed';
}

/** Says that the profile of the signed-in account did not load, and loads it again. */
export function ProfileFailure({
  error,
  onRetry,
}: {
  readonly error: Error;
  readonly onRetry: () => void;
}): ReactElement {
  const { t } = useTranslation('status');
  const { theme } = useTheme();
  const styles = createStyles(theme);
  const message = failureMessage(error);
  return (
    <View accessibilityRole="alert" style={styles.banner}>
      <Text accessibilityLiveRegion="assertive" style={styles.message}>
        {t(message)}
      </Text>
      <ActionButton label={t('retry')} onPress={onRetry} secondary />
    </View>
  );
}

function createStyles(theme: AppTheme) {
  return StyleSheet.create({
    banner: {
      gap: theme.space.small,
      padding: theme.space.medium,
      borderBottomWidth: StyleSheet.hairlineWidth,
      borderColor: theme.color.border,
      backgroundColor: theme.color.surface,
    },
    message: { color: theme.color.error },
  });
}
