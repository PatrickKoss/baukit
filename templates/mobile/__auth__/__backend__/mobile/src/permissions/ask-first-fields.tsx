import type { ReactElement } from 'react';
import { Text, View } from 'react-native';
import {
  askFirstChoices,
  type AgentGrant,
  type AskFirstChoices,
  type GrantForm,
  type Permission,
} from '@baukit/api-runtime/permissions';

import { CheckRow } from './form-fields';
import { usePermissionStyles } from './styles';
import { useTexts } from './texts';

/** Which of the allowed permissions wait for the user before each use. Nothing when none can. */
export function AskFirstFields({
  known,
  credential,
  form,
  onChange,
}: {
  readonly known: readonly Permission[];
  /** The grant that the form changes. */
  readonly credential?: AgentGrant;
  readonly form: Pick<GrantForm, 'permissions' | 'objects' | 'askFirst'>;
  readonly onChange: (askFirst: AskFirstChoices) => void;
}): ReactElement | null {
  const { t, label } = useTexts();
  const styles = usePermissionStyles();
  const choices = askFirstChoices(known, form, credential);
  if (choices.length === 0) return null;
  const help = t('askFirst.help');
  return (
    <View style={styles.field}>
      <Text accessibilityRole="header" aria-level={3} style={styles.label}>
        {t('askFirst.title')}
      </Text>
      <Text style={styles.muted}>
        {credential === undefined ? `${help} ${t('askFirst.tokenHelp')}` : help}
      </Text>
      {choices.map(({ scope, asks }) => (
        <CheckRow
          checked={asks}
          key={scope}
          label={t('askFirst.choice', { permission: label(scope) })}
          onChange={(checked) => {
            onChange({ ...form.askFirst, [scope]: checked });
          }}
        />
      ))}
    </View>
  );
}
