import { useRef, useState, type ReactElement } from 'react';
import type { TextInput } from 'react-native';
import {
  invalidTokenFields,
  newToken,
  newTokenForm,
  type NewApiToken,
  type Permission,
  type TokenForm,
} from '@baukit/api-runtime/permissions';

import { AccessFields } from './access-fields';
import { ExpiryField, TextField } from './form-fields';
import { PageDialog, type DialogState } from './page-dialog';
import { useTexts } from './texts';
import { useFormErrors } from './use-form-errors';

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
  const name = useRef<TextInput>(null);
  const errors = useFormErrors(state.failure, {
    name,
  });
  const change = (patch: Partial<TokenForm>): void => {
    setForm({ ...form, ...patch });
  };
  const submit = (): void => {
    const fields = invalidTokenFields(known, form);
    errors.mark(fields);
    if (fields.length === 0) onSubmit(newToken(known, form));
  };
  return (
    <PageDialog
      {...state}
      onSubmit={submit}
      submit={t('form.createToken')}
      title={t('form.newTokenTitle')}
    >
      <TextField
        error={errors.errorOf('name', t('fieldError.name'))}
        help={t('form.nameHelp')}
        inputRef={name}
        label={t('form.name')}
        onChange={(value) => {
          change({ name: value });
        }}
        value={form.name}
      />
      <AccessFields
        errors={errors}
        form={form}
        known={known}
        onChange={change}
        permissionsError={t('fieldError.permissions')}
      />
      <ExpiryField
        days={form.expiresInDays}
        error={errors.errorOf('expiresInDays', t('fieldError.expiry'))}
        onChange={(days) => {
          if (days !== undefined) change({ expiresInDays: days });
        }}
      />
    </PageDialog>
  );
}
