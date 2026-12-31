import { useRef, useState, type ReactElement } from 'react';
import {
  invalidTokenFields,
  newToken,
  newTokenForm,
  type NewApiToken,
  type Permission,
  type TokenForm,
} from '@baukit/api-runtime/permissions';

import { AccessibleDialog } from '../accessible-dialog';
import { TextField } from '../text-field';
import { AccessFields } from './access-fields';
import { DialogEnd, type DialogState } from './dialog-parts';
import { ExpiryField } from './form-fields';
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
  const { copy } = useTexts();
  const [form, setForm] = useState(() => newTokenForm(known));
  const name = useRef<HTMLInputElement>(null);
  const firstPermission = useRef<HTMLInputElement>(null);
  const errors = useFormErrors(state.failure, {
    name,
    permissions: firstPermission,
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
    <AccessibleDialog
      initialFocusRef={name}
      onClose={state.onClose}
      open
      title={copy.form.newTokenTitle}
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
          error={errors.errorOf('name', copy.fieldError.name)}
          help={copy.form.nameHelp}
          inputRef={name}
          label={copy.form.name}
          onChange={(value) => {
            change({ name: value });
          }}
          value={form.name}
        />
        <AccessFields
          errors={errors}
          firstPermission={firstPermission}
          form={form}
          known={known}
          onChange={change}
          permissionsError={copy.fieldError.permissions}
        />
        <ExpiryField
          days={form.expiresInDays}
          error={errors.errorOf('expiresInDays', copy.fieldError.expiry)}
          onChange={(days) => {
            if (days !== undefined) change({ expiresInDays: days });
          }}
        />
        <DialogEnd {...state} submit={copy.form.createToken} />
      </form>
    </AccessibleDialog>
  );
}
