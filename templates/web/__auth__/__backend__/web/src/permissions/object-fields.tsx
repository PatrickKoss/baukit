import { useId, type ReactElement, type RefObject } from 'react';
import {
  hasUnknownLimit,
  invalidObjectTypes,
  lostChoices,
  objectChoice,
  objectTypes,
  usablePermissions,
  type ObjectChoice,
  type ObjectChoices,
  type Permission,
} from '@baukit/api-runtime/permissions';

import { fillText } from '../fill-text';
import { ValidationError } from '../validation-error';
import { ObjectPicker } from './object-picker';
import { countText, typeCopy, useObjectCopy } from './object-texts';
import { permissionList, useTexts } from './texts';
import { useObjectNames } from './use-objects';
import './objects.css';

function ReachChoice({
  label,
  name,
  checked,
  onChoose,
}: {
  readonly label: string;
  readonly name: string;
  readonly checked: boolean;
  readonly onChoose: () => void;
}): ReactElement {
  return (
    <label className="permission">
      <input checked={checked} name={name} onChange={onChoose} type="radio" />
      {label}
    </label>
  );
}

function TypeField({
  type,
  choice,
  onChange,
  invalid,
  searchRef,
}: {
  readonly type: string;
  readonly choice: ObjectChoice;
  readonly onChange: (choice: ObjectChoice) => void;
  readonly invalid: boolean;
  readonly searchRef: RefObject<HTMLInputElement | null> | undefined;
}): ReactElement {
  const copy = useObjectCopy();
  const texts = typeCopy(copy, type);
  const id = useId();
  const names = useObjectNames(type, choice.ids);
  const { ids, onlyChosen } = choice;
  const refusal = ids.length === 0 ? texts.needed : copy.refused;
  const error = invalid && onlyChosen ? refusal : undefined;
  return (
    <fieldset className="permission-group">
      <legend>{texts.legend}</legend>
      {[false, true].map((only) => (
        <ReachChoice
          checked={onlyChosen === only}
          key={String(only)}
          label={only ? texts.only : texts.all}
          name={id}
          onChoose={() => {
            onChange({ ...choice, onlyChosen: only });
          }}
        />
      ))}
      {onlyChosen ? (
        <ObjectPicker
          choice={choice}
          error={error}
          errorId={`${id}-error`}
          names={names}
          onChange={onChange}
          searchRef={searchRef}
          type={type}
        />
      ) : null}
      <ValidationError error={error} id={`${id}-error`} />
    </fieldset>
  );
}

/**
 * For each type of object that can limit a checked permission: all objects, or only chosen ones. It
 * shows nothing when no permission names a type. It always says when a choice goes away, because the
 * remaining permissions can reach more without it.
 */
export function ObjectFields({
  known,
  form,
  onChange,
  invalid,
  refused,
  searchRef,
}: {
  readonly known: readonly Permission[];
  readonly form: { readonly permissions: readonly string[]; readonly objects: ObjectChoices };
  readonly onChange: (objects: ObjectChoices) => void;
  /** Whether the form found a choice incomplete or the API refused it. */
  readonly invalid: boolean;
  /** Whether the API refused the choice. */
  readonly refused: boolean;
  /** The search field to correct a refused choice with. */
  readonly searchRef: RefObject<HTMLInputElement | null>;
}): ReactElement | null {
  const texts = useTexts();
  const copy = useObjectCopy();
  const types = objectTypes(known, form);
  const lost = lostChoices(known, form);
  const newer = hasUnknownLimit(known, form);
  if (types.length === 0 && lost.types.length === 0 && !newer) return null;
  const incomplete = invalidObjectTypes(known, form);
  const usable = usablePermissions(known, form);
  const closed = form.permissions.filter((scope) => !usable.includes(scope));
  const notes = [
    ...(newer ? [copy.newer] : []),
    ...(closed.length === 0
      ? []
      : [fillText(copy.blocked, { permissions: permissionList(texts, closed) })]),
    ...lost.types.map((type) =>
      fillText(copy.lost, {
        choice: countText(typeCopy(copy, type), objectChoice(form, type).ids.length),
      }),
    ),
    ...(lost.opensAll ? [copy.opensAll] : []),
  ];
  return (
    <>
      {types.map((type) => (
        <TypeField
          choice={objectChoice(form, type)}
          invalid={incomplete.length === 0 ? refused : invalid && incomplete.includes(type)}
          key={type}
          onChange={(choice) => {
            onChange({ ...form.objects, [type]: choice });
          }}
          searchRef={type === (incomplete[0] ?? types[0]) ? searchRef : undefined}
          type={type}
        />
      ))}
      <p className="risk" role="status">
        {notes.join(' ')}
      </p>
    </>
  );
}
