import type { ChosenResources } from './chosen-objects-api.js';
import type { ApiToken, Permission } from './permissions-api.js';

/** The most objects of one type that a token or grant can be limited to. */
export const MAX_CHOSEN_OBJECTS = 100;

/**
 * The choice for one type of object. `ids` stays when a person goes back to all objects, so that a
 * second change of mind loses nothing. It counts only together with `onlyChosen`.
 */
export interface ObjectChoice {
  readonly onlyChosen: boolean;
  readonly ids: readonly string[];
}

/** The choices of a form by type. A type without an entry means all objects. */
export type ObjectChoices = Readonly<Record<string, ObjectChoice>>;

interface ChoiceForm {
  readonly permissions: readonly string[];
  readonly objects: ObjectChoices;
}

type Limited = Pick<ApiToken, 'resources'>;

const ALL_OBJECTS: ObjectChoice = { onlyChosen: false, ids: [] };

export function objectChoices({ resources }: Limited = {}): ObjectChoices {
  return Object.fromEntries(
    Object.entries(resources ?? {}).map(([type, ids]) => [type, { onlyChosen: true, ids }]),
  );
}

export function objectChoice(form: Pick<ChoiceForm, 'objects'>, type: string): ObjectChoice {
  return form.objects[type] ?? ALL_OBJECTS;
}

const limitedTypes = (objects: ObjectChoices): readonly string[] =>
  Object.entries(objects)
    .filter(([, { onlyChosen }]) => onlyChosen)
    .map(([type]) => type);

const isKnownType = (known: readonly Permission[], type: string): boolean =>
  known.some(({ within }) => within === type);

const isKnownScope = (known: readonly Permission[], scope: string): boolean =>
  known.some((permission) => permission.scope === scope);

/**
 * The types to offer a choice for: the ones that can limit a checked permission. A checked permission
 * that is not in `known` may use any type, so with one the types that have a choice stay too.
 */
export function objectTypes(
  known: readonly Permission[],
  { permissions, objects }: ChoiceForm,
): readonly string[] {
  const used = known
    .filter(({ scope }) => permissions.includes(scope))
    .flatMap(({ within }) => (within === undefined ? [] : [within]));
  const canJudge = permissions.every((scope) => isKnownScope(known, scope));
  const kept = canJudge ? [] : Object.keys(objects).filter((type) => isKnownType(known, type));
  return [...new Set([...used, ...kept])];
}

/**
 * The types that limit the token or grant once `form` is saved. A type that no known permission names
 * comes from a newer server and always stays.
 */
function savedTypes(known: readonly Permission[], form: ChoiceForm): readonly string[] {
  const offered = objectTypes(known, form);
  return limitedTypes(form.objects).filter(
    (type) => offered.includes(type) || !isKnownType(known, type),
  );
}

/** Whether a limit applies that this client can neither name nor change. Saving keeps it. */
export function hasUnknownLimit(
  known: readonly Permission[],
  { objects }: Pick<ChoiceForm, 'objects'>,
): boolean {
  return limitedTypes(objects).some((type) => !isKnownType(known, type));
}

/** Adds or removes one object. An object above `MAX_CHOSEN_OBJECTS` is not added. */
export function withObject(choice: ObjectChoice, id: string, chosen: boolean): ObjectChoice {
  const others = choice.ids.filter((each) => each !== id);
  if (!chosen) return { ...choice, ids: others };
  return choice.ids.includes(id) || isChoiceFull(choice)
    ? choice
    : { ...choice, ids: [...others, id] };
}

export function isChoiceFull({ ids }: ObjectChoice): boolean {
  return ids.length >= MAX_CHOSEN_OBJECTS;
}

/** The types whose choice cannot be saved: only chosen objects, and none or too many are chosen. */
export function invalidObjectTypes(
  known: readonly Permission[],
  form: ChoiceForm,
): readonly string[] {
  return objectTypes(known, form).filter((type) => {
    if (!objectChoice(form, type).onlyChosen) return false;
    const count = objectChoice(form, type).ids.length;
    return count === 0 || count > MAX_CHOSEN_OBJECTS;
  });
}

/**
 * Whether the choice of objects closes `scope`. With a choice, only permissions whose type is limited
 * too work, and the others are not saved. A permission that is not in `known` is never closed here,
 * because only the server knows its type.
 */
export function isClosedByChoice(
  known: readonly Permission[],
  form: ChoiceForm,
  scope: string,
): boolean {
  if (!isKnownScope(known, scope)) return false;
  const limited = savedTypes(known, form);
  const within = known.find((permission) => permission.scope === scope)?.within;
  return limited.length > 0 && (within === undefined || !limited.includes(within));
}

/** The checked permissions that are saved. */
export function usablePermissions(
  known: readonly Permission[],
  form: ChoiceForm,
): readonly string[] {
  return form.permissions.filter((scope) => !isClosedByChoice(known, form, scope));
}

export interface LostChoices {
  /** The limited types that no checked permission uses any more. */
  readonly types: readonly string[];
  /** Whether no limit is left, so that the checked permissions cover all objects. */
  readonly opensAll: boolean;
}

/**
 * The choices that saving `form` takes away, because the last permission that uses them is off. Always
 * show them: with `opensAll` the remaining permissions reach more than before.
 */
export function lostChoices(known: readonly Permission[], form: ChoiceForm): LostChoices {
  const saved = savedTypes(known, form);
  const types = limitedTypes(form.objects).filter((type) => !saved.includes(type));
  return {
    types,
    opensAll: types.length > 0 && saved.length === 0 && form.permissions.length > 0,
  };
}

/** `form` with only the permissions and the choices that are saved. */
export function savedChoice<Form extends ChoiceForm>(
  known: readonly Permission[],
  form: Form,
): Form {
  const objects = Object.fromEntries(
    savedTypes(known, form).map((type) => [type, objectChoice(form, type)]),
  );
  return { ...form, permissions: usablePermissions(known, form), objects };
}

/** How many objects a token or grant is limited to, by type. Empty when it reaches all. */
export function chosenCounts({
  resources,
}: Limited): readonly { readonly type: string; readonly count: number }[] {
  return Object.entries(resources ?? {}).map(([type, ids]) => ({ type, count: ids.length }));
}

/** `null` is all objects. */
function checkedResources(known: readonly Permission[], form: ChoiceForm): ChosenResources | null {
  if (invalidObjectTypes(known, form).length > 0) {
    throw new RangeError('A choice of objects is invalid. Check the form first.');
  }
  const limited = savedTypes(known, form).map(
    (type) => [type, objectChoice(form, type).ids] as const,
  );
  return limited.length === 0 ? null : Object.fromEntries(limited);
}

export function newResources(
  known: readonly Permission[],
  form: ChoiceForm,
): { readonly resources?: ChosenResources } {
  const resources = checkedResources(known, form);
  return resources === null ? {} : { resources };
}

export function isSameSet(left: readonly string[], right: readonly string[]): boolean {
  const [a, b] = [new Set(left), new Set(right)];
  return a.size === b.size && [...a].every((each) => b.has(each));
}

function isSameChoice(left: ObjectChoice, right: ObjectChoice): boolean {
  if (!left.onlyChosen && !right.onlyChosen) return true;
  return left.onlyChosen === right.onlyChosen && isSameSet(left.ids, right.ids);
}

export function areObjectsChanged(credential: Limited, objects: ObjectChoices): boolean {
  const saved = objectChoices(credential);
  return [...Object.keys(saved), ...Object.keys(objects)].some(
    (type) =>
      !isSameChoice(objectChoice({ objects: saved }, type), objectChoice({ objects }, type)),
  );
}

/** Empty when the person changed no choice. `resources: null` opens the grant to all objects again. */
export function changedResources(
  known: readonly Permission[],
  credential: Limited,
  form: ChoiceForm,
): { readonly resources?: ChosenResources | null } {
  const resources = checkedResources(known, form);
  return areObjectsChanged(credential, savedChoice(known, form).objects) ? { resources } : {};
}
