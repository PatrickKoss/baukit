import { useRef, useState, type ReactElement } from 'react';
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

import { AccessibleDialog } from '../accessible-dialog';
import { fillText } from '../fill-text';
import { TextField } from '../text-field';
import { focusFirstInvalid } from '../validation';
import { DialogEnd, type DialogState } from './dialog-parts';
import { ExpiryField, PermissionFields } from './form-fields';
import { formatDay, useTexts } from './texts';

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
  const { copy } = useTexts();
  const [form, setForm] = useState(() => grantForm(grant));
  const [invalid, setInvalid] = useState<readonly PermissionField[]>([]);
  const label = useRef<HTMLInputElement>(null);
  const refused = state.failure?.code === 'invalid_fields' ? state.failure.fields : [];
  const errorOf = (field: PermissionField, text: string): string | undefined =>
    invalid.includes(field) || refused.includes(field) ? text : undefined;
  const change = (patch: Partial<GrantForm>): void => {
    setForm({ ...form, ...patch });
  };
  const submit = (): void => {
    const fields = invalidGrantFields(form);
    setInvalid(fields);
    if (focusFirstInvalid([{ invalid: fields.includes('label'), element: label.current }])) return;
    if (isGrantChanged(grant, form)) onSubmit(grantChange(grant, form));
    else state.onClose();
  };
  return (
    <AccessibleDialog
      initialFocusRef={label}
      onClose={state.onClose}
      open
      title={fillText(copy.form.changeTitle, { name: agentName(grant) })}
    >
      <form
        noValidate
        onSubmit={(event) => {
          event.preventDefault();
          submit();
        }}
      >
        <TextField
          autoComplete="off"
          error={errorOf('label', copy.fieldError.label)}
          help={copy.form.labelHelp}
          inputRef={label}
          label={copy.form.label}
          onChange={(value) => {
            change({ label: value });
          }}
          value={form.label}
        />
        <PermissionFields
          error={errorOf('permissions', copy.failure.invalid_fields)}
          held={grant.permissions}
          known={known}
          onChange={(permissions) => {
            change({ permissions });
          }}
          selected={form.permissions}
        />
        <ExpiryField
          days={form.expiresInDays}
          error={errorOf('expiresAt', copy.fieldError.expiry)}
          keep={fillText(copy.form.keepExpiry, { date: formatDay(grant.expiresAt) })}
          onChange={(expiresInDays) => {
            change({ expiresInDays });
          }}
        />
        <DialogEnd {...state} submit={copy.save} />
      </form>
    </AccessibleDialog>
  );
}
