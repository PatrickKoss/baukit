import { useRef, useState, type ReactElement } from 'react';
import type { TextInput } from 'react-native';
import {
  invalidTokenFields,
  newTokenForm,
  type NewApiToken,
  type Permission,
  type PermissionField,
} from '@baukit/api-runtime/permissions';

import { ExpiryField, PermissionFields, TextField } from './form-fields';
import { PageDialog, type DialogState } from './page-dialog';
import { useTexts } from './texts';

export function TokenDialog({
  known,
  onSubmit,
  ...state
}: DialogState & {
  readonly known: readonly Permission[];
  readonly onSubmit: (token: NewApiToken) => void;
}): ReactElement {
  const { t } = useTexts();
  const [form, setForm] = useState(() => newTokenForm(known));
  const [invalid, setInvalid] = useState<readonly PermissionField[]>([]);
  const name = useRef<TextInput>(null);
  const refused = state.failure?.code === 'invalid_fields' ? state.failure.fields : [];
  const errorOf = (field: PermissionField, key: string): string | undefined =>
    invalid.includes(field) || refused.includes(field) ? t(key) : undefined;
  const change = (patch: Partial<NewApiToken>): void => {
    setForm({ ...form, ...patch });
  };
  const submit = (): void => {
    const fields = invalidTokenFields(form);
    setInvalid(fields);
    if (fields.includes('name')) name.current?.focus();
    if (fields.length === 0) onSubmit({ ...form, name: form.name.trim() });
  };
  return (
    <PageDialog
      {...state}
      onSubmit={submit}
      submit={t('form.createToken')}
      title={t('form.newTokenTitle')}
    >
      <TextField
        error={errorOf('name', 'fieldError.name')}
        help={t('form.nameHelp')}
        inputRef={name}
        label={t('form.name')}
        onChange={(value) => {
          change({ name: value });
        }}
        value={form.name}
      />
      <PermissionFields
        error={errorOf('permissions', 'fieldError.permissions')}
        held={[]}
        known={known}
        onChange={(permissions) => {
          change({ permissions });
        }}
        selected={form.permissions}
      />
      <ExpiryField
        days={form.expiresInDays}
        error={errorOf('expiresInDays', 'fieldError.expiry')}
        onChange={(days) => {
          if (days !== undefined) change({ expiresInDays: days });
        }}
      />
    </PageDialog>
  );
}
