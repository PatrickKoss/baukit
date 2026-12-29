import { useRef, useState, type ReactElement } from 'react';
import type { TextInput } from 'react-native';
import {
  agentName,
  grantChange,
  grantForm,
  invalidGrantFields,
  isGrantChanged,
  type AgentGrant,
  type AgentGrantChange,
  type GrantForm,
  type Permission,
} from '@baukit/api-runtime/permissions';

import { AccessFields } from './access-fields';
import { ExpiryField, TextField } from './form-fields';
import { PageDialog, type DialogState } from './page-dialog';
import { useTexts } from './texts';
import { useFormErrors } from './use-form-errors';

export function AgentDialog({
  grant,
  known,
  onSubmit,
  ...state
}: DialogState & {
  readonly grant: AgentGrant;
  readonly known: readonly Permission[];
  readonly onSubmit: (change: AgentGrantChange) => void;
}): ReactElement {
  const { t, day } = useTexts();
  const [form, setForm] = useState(() => grantForm(grant));
  const label = useRef<TextInput>(null);
  const errors = useFormErrors(state.failure, {
    label,
  });
  const change = (patch: Partial<GrantForm>): void => {
    setForm({ ...form, ...patch });
  };
  const submit = (): void => {
    const fields = invalidGrantFields(known, form);
    errors.mark(fields);
    if (fields.length > 0) return;
    if (isGrantChanged(known, grant, form)) onSubmit(grantChange(known, grant, form));
    else state.onClose();
  };
  return (
    <PageDialog
      {...state}
      onSubmit={submit}
      submit={t('save')}
      title={t('form.changeTitle', { name: agentName(grant) })}
    >
      <TextField
        error={errors.errorOf('label', t('fieldError.label'))}
        help={t('form.labelHelp')}
        inputRef={label}
        label={t('form.label')}
        onChange={(value) => {
          change({ label: value });
        }}
        value={form.label}
      />
      <AccessFields
        credential={grant}
        errors={errors}
        form={form}
        known={known}
        onChange={change}
        permissionsError={t('failure.invalid_fields')}
      />
      <ExpiryField
        days={form.expiresInDays}
        error={errors.errorOf('expiresAt', t('fieldError.expiry'))}
        keep={t('form.keepExpiry', { date: day(grant.expiresAt) })}
        onChange={(expiresInDays) => {
          change({ expiresInDays });
        }}
      />
    </PageDialog>
  );
}
