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

import { ExpiryField, PermissionFields, TextField } from './form-fields';
import { LimitFields } from './limit-fields';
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
  const { errorOf, limitInputs, mark } = useFormErrors(state.failure, { label });
  const change = (patch: Partial<GrantForm>): void => {
    setForm({ ...form, ...patch });
  };
  const submit = (): void => {
    const fields = invalidGrantFields(known, form);
    mark(fields);
    if (fields.length > 0) return;
    if (isGrantChanged(grant, form)) onSubmit(grantChange(grant, form));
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
        error={errorOf('label', t('fieldError.label'))}
        help={t('form.labelHelp')}
        inputRef={label}
        label={t('form.label')}
        onChange={(value) => {
          change({ label: value });
        }}
        value={form.label}
      />
      <PermissionFields
        error={errorOf('permissions', t('failure.invalid_fields'))}
        held={grant.permissions}
        known={known}
        onChange={(permissions) => {
          change({ permissions });
        }}
        selected={form.permissions}
      />
      <LimitFields
        credential={grant}
        errorOf={errorOf}
        form={form}
        inputRefs={limitInputs}
        known={known}
        onChange={change}
      />
      <ExpiryField
        days={form.expiresInDays}
        error={errorOf('expiresAt', t('fieldError.expiry'))}
        keep={t('form.keepExpiry', { date: day(grant.expiresAt) })}
        onChange={(expiresInDays) => {
          change({ expiresInDays });
        }}
      />
    </PageDialog>
  );
}
