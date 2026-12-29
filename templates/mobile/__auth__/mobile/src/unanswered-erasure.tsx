import { useContext, type ReactElement } from 'react';
import { Text } from 'react-native';
import { useTranslation } from 'react-i18next';
import { useAsyncAction } from '@baukit/async/react';

import { ActionButton } from './action-button';
import { productScreenStyles } from './screen-styles';
import { useTheme } from './theme';
import { UnansweredErasureContext, type UnansweredErasures } from './unanswered-erasure-context';

function Notice({
  deleteUnansweredErasures,
}: Pick<UnansweredErasures, 'deleteUnansweredErasures'>): ReactElement {
  const { t } = useTranslation('home');
  const styles = productScreenStyles(useTheme().theme);
  const { state, run } = useAsyncAction(deleteUnansweredErasures);
  return (
    <>
      <Text style={styles.muted}>{t('erasure.unanswered')}</Text>
      {state.status === 'failed' ? (
        <Text accessibilityRole="alert" accessibilityLiveRegion="polite" style={styles.error}>
          {t('erasure.deleteFromDeviceFailed')}
        </Text>
      ) : null}
      <ActionButton
        label={t('erasure.deleteFromDevice')}
        disabled={state.status === 'running'}
        onPress={() => {
          run();
        }}
        secondary
      />
    </>
  );
}

/** For a signed-out person: data of an account whose deletion got no answer is still on this device. */
export function UnansweredErasure(): ReactElement | null {
  const erasures = useContext(UnansweredErasureContext);
  if (erasures?.hasUnansweredErasure !== true) return null;
  return <Notice deleteUnansweredErasures={erasures.deleteUnansweredErasures} />;
}
