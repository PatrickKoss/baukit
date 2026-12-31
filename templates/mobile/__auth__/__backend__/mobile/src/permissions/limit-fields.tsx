import type { ReactElement, RefObject } from 'react';
import { Text, View, type TextInput } from 'react-native';
import {
  limitFields,
  needsSpendLimit,
  type AgentGrant,
  type LimitField,
  type LimitTexts,
  type Permission,
} from '@baukit/api-runtime/permissions';

import { TextField } from './form-fields';
import { usePermissionStyles } from './styles';
import { useTexts } from './texts';

/** The daily limits of a token or grant. An empty field is no limit. */
export function LimitFields({
  known,
  credential,
  form,
  onChange,
  errorOf,
  inputRefs,
}: {
  readonly known: readonly Permission[];
  readonly credential?: AgentGrant;
  readonly form: LimitTexts & { readonly permissions: readonly string[] };
  readonly onChange: (patch: Partial<LimitTexts>) => void;
  readonly errorOf: (field: LimitField, text: string) => string | undefined;
  readonly inputRefs: Readonly<Record<LimitField, RefObject<TextInput | null>>>;
}): ReactElement {
  const { t, limitRange, resetTime } = useTexts();
  const styles = usePermissionStyles();
  const help = {
    writeLimitPerDay: t('limits.writeHelp'),
    spendLimitPerDay: t(
      needsSpendLimit(known, form.permissions) ? 'limits.spendNeeded' : 'limits.spendHelp',
    ),
  };
  return (
    <View style={styles.field}>
      <Text accessibilityRole="header" aria-level={3} style={styles.label}>
        {t('limits.title')}
      </Text>
      <Text style={styles.muted}>{t('limits.reset', { time: resetTime() })}</Text>
      {limitFields(known, credential).map((field) => (
        <TextField
          error={errorOf(field, t('limits.error', limitRange))}
          help={help[field]}
          inputMode="numeric"
          inputRef={inputRefs[field]}
          key={field}
          label={t(`limits.field.${field}`)}
          onChange={(value) => {
            onChange({ [field]: value });
          }}
          value={form[field]}
        />
      ))}
    </View>
  );
}
