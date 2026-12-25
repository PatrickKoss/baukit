import type { ReactElement } from 'react';
import { Text } from 'react-native';
import { useTranslation } from 'react-i18next';

import { ActionButton } from './action-button';
import { productScreenStyles } from './screen-styles';
import { useTheme } from './theme';

/** Says that nobody could confirm the remembered account yet, and that it was not signed out. */
export function SessionUnavailable({
  onRetry,
  onSignIn,
}: {
  readonly onRetry: () => void;
  readonly onSignIn: () => void;
}): ReactElement {
  const { t } = useTranslation(['settings', 'status']);
  const styles = productScreenStyles(useTheme().theme);
  return (
    <>
      <Text accessibilityRole="alert" accessibilityLiveRegion="polite" style={styles.muted}>
        {t('sessionUnavailable')}
      </Text>
      <ActionButton label={t('status:retry')} onPress={onRetry} />
      <ActionButton label={t('signInRefusal.signInAgain')} onPress={onSignIn} secondary />
    </>
  );
}
