import { useId, type ReactElement, type ReactNode, type RefObject } from 'react';
import {
  addedRisks,
  groupPermissions,
  isClosedByChoice,
  usablePermissions,
  withPermission,
  type ObjectChoices,
  type Permission,
} from '@baukit/api-runtime/permissions';

import { fillText } from '../fill-text';
import { validationAccessibilityProps } from '../validation';
import { ValidationError } from '../validation-error';
import { useObjectCopy } from './object-texts';
import { permissionLabel } from './permission-labels';
import { permissionList, useTexts } from './texts';

const LIFETIMES = [7, 30, 90, 365] as const;

/** `days` is `undefined` for the expiry that `keep` describes. */
export function ExpiryField({
  days,
  keep,
  onChange,
  error,
}: {
  readonly days: number | undefined;
  readonly keep?: string;
  readonly onChange: (days: number | undefined) => void;
  readonly error: string | undefined;
}): ReactElement {
  const { copy } = useTexts();
  const id = useId();
  return (
    <>
      <label htmlFor={id}>{copy.form.expiry}</label>
      <select
        id={id}
        onChange={(event) => {
          const { value } = event.currentTarget;
          onChange(value === '' ? undefined : Number(value));
        }}
        value={days ?? ''}
        {...validationAccessibilityProps({ error, errorId: `${id}-error` })}
      >
        {keep === undefined ? null : <option value="">{keep}</option>}
        {LIFETIMES.map((lifetime) => (
          <option key={lifetime} value={lifetime}>
            {fillText(copy.form.days, { days: String(lifetime) })}
          </option>
        ))}
      </select>
      <ValidationError error={error} id={`${id}-error`} />
    </>
  );
}

function PermissionGroupField({
  legend,
  children,
}: {
  readonly legend: string;
  readonly children: ReactNode;
}): ReactElement {
  return (
    <fieldset className="permission-group">
      <legend>{legend}</legend>
      {children}
    </fieldset>
  );
}

/** One group of checkboxes for each action. `held` are the scopes before the change. */
export function PermissionFields({
  known,
  held,
  selected,
  objects,
  onChange,
  error,
  firstRef,
}: {
  readonly known: readonly Permission[];
  readonly held: readonly string[];
  readonly selected: readonly string[];
  /** A choice of objects closes permissions. */
  readonly objects: ObjectChoices;
  readonly onChange: (selected: readonly string[]) => void;
  readonly error: string | undefined;
  readonly firstRef?: RefObject<HTMLInputElement | null>;
}): ReactElement {
  const texts = useTexts();
  const { copy, language } = texts;
  const { closed } = useObjectCopy();
  const errorId = useId();
  const groups = groupPermissions(known, [...held, ...selected]);
  const first = groups[0]?.scopes[0];
  const form = { permissions: selected, objects };
  const risks = addedRisks(known, held, usablePermissions(known, form));
  return (
    <>
      {groups.map(({ action, scopes }) => (
        <PermissionGroupField key={action} legend={copy.groups[action]}>
          {action === 'unknown' ? <p className="field-help">{copy.form.unknownHelp}</p> : null}
          {scopes.map((scope) => (
            <label className="permission" key={scope}>
              <input
                checked={selected.includes(scope)}
                onChange={(event) => {
                  onChange(withPermission(known, selected, scope, event.currentTarget.checked));
                }}
                ref={scope === first ? firstRef : undefined}
                type="checkbox"
                {...validationAccessibilityProps({ error, errorId })}
              />
              <span>
                {permissionLabel(language, scope)}
                {isClosedByChoice(known, form, scope) ? (
                  <>
                    {' '}
                    <span className="field-help closed">{closed}</span>
                  </>
                ) : null}
              </span>
            </label>
          ))}
        </PermissionGroupField>
      ))}
      <ValidationError error={error} id={errorId} />
      <p className="risk" role="status">
        {risks.length === 0
          ? ''
          : fillText(copy.form.risks, { permissions: permissionList(texts, risks) })}
      </p>
    </>
  );
}
