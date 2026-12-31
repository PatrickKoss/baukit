import { useEffect, useRef, useSyncExternalStore, type ReactElement } from 'react';
import { AppState, Text, View } from 'react-native';
import { focusAccessibilityElement } from '@baukit/a11y-core';
import type { CreatedApiToken } from '@baukit/api-runtime/permissions';
import { useAsyncAction } from '@baukit/async/react';
import { setStringAsync } from 'expo-clipboard';

import { ActionButton } from '../action-button';
import { Notice } from './notice';
import { useHiddenFromRecentApps } from './recent-apps';
import { usePermissionStyles } from './styles';
import { useTexts } from './texts';

const COVER = '••••••••';

async function copyToClipboard(text: string): Promise<void> {
  if (!(await setStringAsync(text))) throw new Error('The clipboard did not take the text.');
}

function subscribeToAppState(listener: () => void): () => void {
  const subscription = AppState.addEventListener('change', listener);
  return () => {
    subscription.remove();
  };
}

function isAppInBack(): boolean {
  return AppState.currentState === 'inactive' || AppState.currentState === 'background';
}

/**
 * The only place that shows the secret of a new token. It goes with this component. On Android the
 * secret is covered until the app's picture in the list of recent apps is hidden, and stays covered
 * when that fails. On iOS and in a browser it is covered while the app is not in front.
 */
export function CreatedToken({
  created,
  onDone,
}: {
  readonly created: CreatedApiToken;
  readonly onDone: () => void;
}): ReactElement {
  const { t } = useTexts();
  const styles = usePermissionStyles();
  const heading = useRef<Text>(null);
  const isInBack = useSyncExternalStore(subscribeToAppState, isAppInBack);
  const isHidden = useHiddenFromRecentApps();
  const copying = useAsyncAction(copyToClipboard);
  const copyFailed = isHidden ? t('secret.copyFailed') : t('secret.copyFailedCovered');
  useEffect(() => {
    focusAccessibilityElement(heading);
  }, [created]);
  return (
    <View style={styles.card}>
      <Text accessibilityRole="header" aria-level={3} ref={heading} style={styles.name}>
        {t('secret.title', { name: created.name })}
      </Text>
      <Text style={styles.text}>{t('secret.text')}</Text>
      <Text selectable style={styles.token}>
        {isHidden && !isInBack ? created.token : COVER}
      </Text>
      <View style={styles.actions}>
        <ActionButton
          label={t('secret.copy')}
          onPress={() => {
            copying.run(created.token);
          }}
        />
        <ActionButton label={t('secret.done')} onPress={onDone} secondary />
      </View>
      <Notice text={copying.state.status === 'done' ? t('secret.copied') : undefined} tone="done" />
      <Notice text={copying.state.status === 'failed' ? copyFailed : undefined} tone="error" />
    </View>
  );
}
