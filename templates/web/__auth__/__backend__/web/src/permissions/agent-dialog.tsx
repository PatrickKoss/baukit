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
import { AccessFields } from './access-fields';
import { DialogEnd, type DialogState } from './dialog-parts';
import { ExpiryField } from './form-fields';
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
          error={errors.errorOf('label', copy.fieldError.label)}
          help={copy.form.labelHelp}
          inputRef={label}
          label={copy.form.label}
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
          permissionsError={copy.failure.invalid_fields}
        />
        <ExpiryField
          days={form.expiresInDays}
          error={errors.errorOf('expiresAt', copy.fieldError.expiry)}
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
