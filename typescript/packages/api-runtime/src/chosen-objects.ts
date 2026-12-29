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

/**
 * The types to offer a choice for: the ones that can limit a checked permission, and the ones that are
 * limited already. It is empty for a product whose permissions name no type.
 */
export function objectTypes(known: readonly Permission[], form: ChoiceForm): readonly string[] {
  const used = known
    .filter(({ scope }) => form.permissions.includes(scope))
    .flatMap(({ within }) => (within === undefined ? [] : [within]));
  return [...new Set([...used, ...limitedTypes(form.objects)])];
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
export function invalidObjectTypes(objects: ObjectChoices): readonly string[] {
  return limitedTypes(objects).filter((type) => {
    const count = objects[type]?.ids.length ?? 0;
    return count === 0 || count > MAX_CHOSEN_OBJECTS;
  });
}

/**
 * The checked permissions that do not work with these choices. A limited token or grant can use only
 * permissions whose type is limited too.
 */
export function blockedByChoice(
  known: readonly Permission[],
  { permissions, objects }: ChoiceForm,
): readonly string[] {
  const limited = limitedTypes(objects);
  if (limited.length === 0) return [];
  const usable = known
    .filter(({ within }) => within !== undefined && limited.includes(within))
    .map(({ scope }) => scope);
  return permissions.filter((scope) => !usable.includes(scope));
}

/** How many objects a token or grant is limited to, by type. Empty when it reaches all. */
export function chosenCounts({
  resources,
}: Limited): readonly { readonly type: string; readonly count: number }[] {
  return Object.entries(resources ?? {}).map(([type, ids]) => ({ type, count: ids.length }));
}

/** `null` is all objects. */
function checkedResources(objects: ObjectChoices): ChosenResources | null {
  if (invalidObjectTypes(objects).length > 0) {
    throw new RangeError('A choice of objects is invalid. Check the form first.');
  }
  const limited = limitedTypes(objects).map(
    (type) => [type, objectChoice({ objects }, type).ids] as const,
  );
  return limited.length === 0 ? null : Object.fromEntries(limited);
}

export function newResources(objects: ObjectChoices): { readonly resources?: ChosenResources } {
  const resources = checkedResources(objects);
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
  credential: Limited,
  objects: ObjectChoices,
): { readonly resources?: ChosenResources | null } {
  const resources = checkedResources(objects);
  return areObjectsChanged(credential, objects) ? { resources } : {};
}
