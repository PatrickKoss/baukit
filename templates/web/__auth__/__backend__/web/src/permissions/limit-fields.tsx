import { useId, type ReactElement, type RefObject } from 'react';
import {
  limitFields,
  needsSpendLimit,
  type AgentGrant,
  type LimitField,
  type LimitTexts,
  type Permission,
} from '@baukit/api-runtime/permissions';

import { fillText } from '../fill-text';
import { TextField } from '../text-field';
import { formatResetTime, limitRange, useTexts } from './texts';

/** The daily limits of a token or grant. An empty field is no limit. */
export function LimitFields({
  known,
  credential,
  form,
  onChange,
  errorOf,
  inputRefs,
}: {
  readonly known: readonly Permission[];
  readonly credential?: AgentGrant;
  readonly form: LimitTexts & { readonly permissions: readonly string[] };
  readonly onChange: (patch: Partial<LimitTexts>) => void;
  readonly errorOf: (field: LimitField, text: string) => string | undefined;
  readonly inputRefs: Readonly<Record<LimitField, RefObject<HTMLInputElement | null>>>;
}): ReactElement {
  const { limits } = useTexts().copy;
  const resetId = useId();
  const help = {
    writeLimitPerDay: limits.writeHelp,
    spendLimitPerDay: needsSpendLimit(known, form.permissions)
      ? limits.spendNeeded
      : limits.spendHelp,
  };
  return (
    <fieldset aria-describedby={resetId} className="permission-group limits">
      <legend>{limits.title}</legend>
      <p className="field-help" id={resetId}>
        {fillText(limits.reset, { time: formatResetTime() })}
      </p>
      {limitFields(known, credential).map((field) => (
        <TextField
          autoComplete="off"
          error={errorOf(field, fillText(limits.error, limitRange()))}
          help={help[field]}
          inputMode="numeric"
          inputRef={inputRefs[field]}
          key={field}
          label={limits.field[field]}
          onChange={(value) => {
            onChange({ [field]: value });
          }}
          value={form[field]}
        />
      ))}
    </fieldset>
  );
}
