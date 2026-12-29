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

import { ExpiryField, PermissionFields, TextField } from './form-fields';
import { LimitFields } from './limit-fields';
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
  const { errorOf, limitInputs, mark } = useFormErrors(state.failure, { name });
  const change = (patch: Partial<TokenForm>): void => {
    setForm({ ...form, ...patch });
  };
  const submit = (): void => {
    const fields = invalidTokenFields(known, form);
    mark(fields);
    if (fields.length === 0) onSubmit(newToken(form));
  };
  return (
    <PageDialog
      {...state}
      onSubmit={submit}
      submit={t('form.createToken')}
      title={t('form.newTokenTitle')}
    >
      <TextField
        error={errorOf('name', t('fieldError.name'))}
        help={t('form.nameHelp')}
        inputRef={name}
        label={t('form.name')}
        onChange={(value) => {
          change({ name: value });
        }}
        value={form.name}
      />
      <PermissionFields
        error={errorOf('permissions', t('fieldError.permissions'))}
        held={[]}
        known={known}
        onChange={(permissions) => {
          change({ permissions });
        }}
        selected={form.permissions}
      />
      <LimitFields
        errorOf={errorOf}
        form={form}
        inputRefs={limitInputs}
        known={known}
        onChange={change}
      />
      <ExpiryField
        days={form.expiresInDays}
        error={errorOf('expiresInDays', t('fieldError.expiry'))}
        onChange={(days) => {
          if (days !== undefined) change({ expiresInDays: days });
        }}
      />
    </PageDialog>
  );
}
