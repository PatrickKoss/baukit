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
} from '@baukit/api-runtime/permissions';

import { AccessibleDialog } from '../accessible-dialog';
import { fillText } from '../fill-text';
import { TextField } from '../text-field';
import { DialogEnd, type DialogState } from './dialog-parts';
import { ExpiryField, PermissionFields } from './form-fields';
import { LimitFields } from './limit-fields';
import { formatDay, useTexts } from './texts';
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
  const { copy } = useTexts();
  const [form, setForm] = useState(() => grantForm(grant));
  const label = useRef<HTMLInputElement>(null);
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
