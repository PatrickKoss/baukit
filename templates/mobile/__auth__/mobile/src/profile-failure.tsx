import type { ReactElement } from 'react';
import { StyleSheet, Text, View } from 'react-native';
import { useSafeAreaInsets } from 'react-native-safe-area-context';
import { isAccountChangedError } from '@baukit/api-runtime';
import { isPersistenceIdentityMismatchError } from '@baukit/data-contracts';
import { useTranslation } from 'react-i18next';

import { ActionButton } from './action-button';
import { useTheme, type AppTheme } from './theme';

function failureMessage(error: Error): 'accountChanged' | 'accountMismatch' | 'profileFailed' {
  if (isAccountChangedError(error)) return 'accountChanged';
  return isPersistenceIdentityMismatchError(error) ? 'accountMismatch' : 'profileFailed';
}

/**
 * Says that the profile of the signed-in account did not load, and loads it again. The native header of a stack always
 * adds the top inset itself, so the notice belongs below the header of a page, and at the top edge without one.
 */
export function ProfileFailure({
  error,
  onRetry,
  belowHeader,
}: {
  readonly error: Error;
  readonly onRetry: () => void;
  readonly belowHeader: boolean;
}): ReactElement {
  const { t } = useTranslation('status');
  const { theme } = useTheme();
  const { top } = useSafeAreaInsets();
  const styles = createStyles(theme, belowHeader ? 0 : top);
  const message = failureMessage(error);
  return (
    <View accessibilityRole="alert" style={styles.banner} testID="profile-failure">
      <Text accessibilityLiveRegion="assertive" style={styles.message}>
        {t(message)}
      </Text>
      <ActionButton label={t('retry')} onPress={onRetry} secondary />
    </View>
  );
}

function createStyles(theme: AppTheme, topInset: number) {
  return StyleSheet.create({
    banner: {
      gap: theme.space.small,
      padding: theme.space.medium,
      paddingTop: topInset + theme.space.medium,
      borderBottomWidth: StyleSheet.hairlineWidth,
      borderColor: theme.color.border,
      backgroundColor: theme.color.surface,
    },
    message: { ...theme.font.regular, color: theme.color.error },
  });
}
