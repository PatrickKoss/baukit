import { useEffect, type ReactElement } from 'react';
import { Text } from 'react-native';
import { announce } from '@baukit/a11y-core';

import { usePermissionStyles } from './styles';

/** An outcome or a failure. A screen reader says it as soon as it shows. */
export function Notice({
  text,
  tone,
}: {
  readonly text: string | undefined;
  readonly tone: 'done' | 'error' | 'muted';
}): ReactElement | null {
  const styles = usePermissionStyles();
  useEffect(() => {
    if (text !== undefined) announce(text, { assertive: tone === 'error' });
  }, [text, tone]);
  return text === undefined ? null : <Text style={styles[tone]}>{text}</Text>;
}
