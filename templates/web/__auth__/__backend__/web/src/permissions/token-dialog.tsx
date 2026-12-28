import { useRef, useState, type ReactElement } from 'react';
import {
  invalidTokenFields,
  newTokenForm,
  type NewApiToken,
  type Permission,
  type PermissionField,
} from '@baukit/api-runtime/permissions';

import { AccessibleDialog } from '../accessible-dialog';
import { TextField } from '../text-field';
import { focusFirstInvalid } from '../validation';
import { DialogEnd, type DialogState } from './dialog-parts';
import { ExpiryField, PermissionFields } from './form-fields';
import { useTexts } from './texts';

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
  const [invalid, setInvalid] = useState<readonly PermissionField[]>([]);
  const name = useRef<HTMLInputElement>(null);
  const firstPermission = useRef<HTMLInputElement>(null);
  const refused = state.failure?.code === 'invalid_fields' ? state.failure.fields : [];
  const errorOf = (field: PermissionField, text: string): string | undefined =>
    invalid.includes(field) || refused.includes(field) ? text : undefined;
  const change = (patch: Partial<NewApiToken>): void => {
    setForm({ ...form, ...patch });
  };
  const submit = (): void => {
    const fields = invalidTokenFields(form);
    setInvalid(fields);
    if (fields.length === 0) {
      onSubmit({ ...form, name: form.name.trim() });
      return;
    }
    focusFirstInvalid([
      { invalid: fields.includes('name'), element: name.current },
      { invalid: fields.includes('permissions'), element: firstPermission.current },
    ]);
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
          error={errorOf('name', copy.fieldError.name)}
          help={copy.form.nameHelp}
          inputRef={name}
          label={copy.form.name}
          onChange={(value) => {
            change({ name: value });
          }}
          value={form.name}
        />
        <PermissionFields
          error={errorOf('permissions', copy.fieldError.permissions)}
          firstRef={firstPermission}
          held={[]}
          known={known}
          onChange={(permissions) => {
            change({ permissions });
          }}
          selected={form.permissions}
        />
        <ExpiryField
          days={form.expiresInDays}
          error={errorOf('expiresInDays', copy.fieldError.expiry)}
          onChange={(days) => {
            if (days !== undefined) change({ expiresInDays: days });
          }}
        />
        <DialogEnd {...state} submit={copy.form.createToken} />
      </form>
    </AccessibleDialog>
  );
}
