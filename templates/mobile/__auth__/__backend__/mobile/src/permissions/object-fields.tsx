import type { ReactElement, RefObject } from 'react';
import { View, type TextInput } from 'react-native';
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

import { RadioField } from '../settings/choice-group';
import { Notice } from './notice';
import { ObjectPicker } from './object-picker';
import { useObjectTexts } from './object-texts';
import { usePermissionStyles } from './styles';
import { useTexts } from './texts';
import { useObjectNames } from './use-objects';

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
  readonly searchRef: RefObject<TextInput | null> | undefined;
}): ReactElement {
  const { t, ofType } = useObjectTexts();
  const styles = usePermissionStyles();
  const names = useObjectNames(type, choice.ids);
  const { ids, onlyChosen } = choice;
  const refusal = ids.length === 0 ? ofType(type, 'needed') : t('refused');
  return (
    <View style={styles.field}>
      <RadioField
        choices={[
          { value: 'all', label: ofType(type, 'all') },
          { value: 'only', label: ofType(type, 'only') },
        ]}
        error={undefined}
        hint={ofType(type, 'help')}
        label={ofType(type, 'legend')}
        onChoose={(value) => {
          onChange({ ...choice, onlyChosen: value === 'only' });
        }}
        selected={onlyChosen ? 'only' : 'all'}
      />
      {onlyChosen ? (
        <ObjectPicker
          choice={choice}
          error={invalid ? refusal : undefined}
          names={names}
          onChange={onChange}
          searchRef={searchRef}
          type={type}
        />
      ) : null}
    </View>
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
  readonly searchRef: RefObject<TextInput | null>;
}): ReactElement | null {
  const { list } = useTexts();
  const { t, count } = useObjectTexts();
  const types = objectTypes(known, form);
  const lost = lostChoices(known, form);
  const newer = hasUnknownLimit(known, form);
  if (types.length === 0 && lost.types.length === 0 && !newer) return null;
  const incomplete = invalidObjectTypes(known, form);
  const usable = usablePermissions(known, form);
  const closed = form.permissions.filter((scope) => !usable.includes(scope));
  const notes = [
    ...(newer ? [t('newer')] : []),
    ...(closed.length === 0 ? [] : [t('blocked', { permissions: list(closed) })]),
    ...lost.types.map((type) =>
      t('lost', { choice: count(type, objectChoice(form, type).ids.length) }),
    ),
    ...(lost.opensAll ? [t('opensAll')] : []),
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
      <Notice text={notes.length === 0 ? undefined : notes.join(' ')} tone="error" />
    </>
  );
}
