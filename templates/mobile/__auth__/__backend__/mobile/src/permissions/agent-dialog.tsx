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
  type PermissionField,
} from '@baukit/api-runtime/permissions';

import { ExpiryField, PermissionFields, TextField } from './form-fields';
import { PageDialog, type DialogState } from './page-dialog';
import { useTexts } from './texts';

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
  const [invalid, setInvalid] = useState<readonly PermissionField[]>([]);
  const label = useRef<TextInput>(null);
  const refused = state.failure?.code === 'invalid_fields' ? state.failure.fields : [];
  const errorOf = (field: PermissionField, key: string): string | undefined =>
    invalid.includes(field) || refused.includes(field) ? t(key) : undefined;
  const change = (patch: Partial<GrantForm>): void => {
    setForm({ ...form, ...patch });
  };
  const submit = (): void => {
    const fields = invalidGrantFields(form);
    setInvalid(fields);
    if (fields.includes('label')) label.current?.focus();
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
        error={errorOf('label', 'fieldError.label')}
        help={t('form.labelHelp')}
        inputRef={label}
        label={t('form.label')}
        onChange={(value) => {
          change({ label: value });
        }}
        value={form.label}
      />
      <PermissionFields
        error={errorOf('permissions', 'failure.invalid_fields')}
        held={grant.permissions}
        known={known}
        onChange={(permissions) => {
          change({ permissions });
        }}
        selected={form.permissions}
      />
      <ExpiryField
        days={form.expiresInDays}
        error={errorOf('expiresAt', 'fieldError.expiry')}
        keep={t('form.keepExpiry', { date: day(grant.expiresAt) })}
        onChange={(expiresInDays) => {
          change({ expiresInDays });
        }}
      />
    </PageDialog>
  );
}
