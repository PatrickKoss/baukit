import { isSameSet, usablePermissions, type ObjectChoices } from './chosen-objects.js';
import type { AgentGrant, Permission } from './permissions-api.js';

/** What a person chose in a form, by scope. A scope without an entry has its saved or first value. */
export type AskFirstChoices = Readonly<Record<string, boolean>>;

interface AskFirstForm {
  readonly permissions: readonly string[];
  readonly objects: ObjectChoices;
  readonly askFirst: AskFirstChoices;
}

type AskingGrant = Pick<AgentGrant, 'permissions' | 'askFirst'>;

/** One permission that can wait for the approval of the user before each use. */
export interface AskFirstChoice {
  readonly scope: string;
  readonly asks: boolean;
}

/** A permission that the grant lacks starts with the question, because somebody is there to answer. */
function savedValue({ permissions, askFirst = [] }: AskingGrant, scope: string): boolean {
  return permissions.includes(scope) ? askFirst.includes(scope) : true;
}

/**
 * The choices to show below the permissions of `form`: the checked permissions that the server lists
 * as `askable`, and the ones for which `grant` asks already. Without `grant` the form is one for a new
 * token, which starts without questions. Empty when the server cannot keep the choice.
 */
export function askFirstChoices(
  known: readonly Permission[],
  form: AskFirstForm,
  grant?: AskingGrant,
): readonly AskFirstChoice[] {
  if (grant !== undefined && grant.askFirst === undefined) return [];
  const isAskable = (scope: string): boolean =>
    known.some((permission) => permission.scope === scope && permission.askable === true);
  return usablePermissions(known, form)
    .filter((scope) => isAskable(scope) || grant?.askFirst?.includes(scope) === true)
    .map((scope) => ({
      scope,
      asks: form.askFirst[scope] ?? (grant === undefined ? false : savedValue(grant, scope)),
    }));
}

const asking = (choices: readonly AskFirstChoice[]): readonly string[] =>
  choices.filter(({ asks }) => asks).map(({ scope }) => scope);

export function newAskFirst(
  known: readonly Permission[],
  form: AskFirstForm,
): { readonly askFirst?: readonly string[] } {
  const choices = askFirstChoices(known, form);
  return choices.length === 0 ? {} : { askFirst: asking(choices) };
}

/** Empty when nothing changed for the permissions that the grant keeps, and none that can ask is new. */
export function changedAskFirst(
  known: readonly Permission[],
  grant: AskingGrant,
  form: AskFirstForm,
): { readonly askFirst?: readonly string[] } {
  const choices = askFirstChoices(known, form, grant);
  const isNew = choices.some(({ scope }) => !grant.permissions.includes(scope));
  const kept = (grant.askFirst ?? []).filter((scope) =>
    choices.some((choice) => choice.scope === scope),
  );
  const askFirst = asking(choices);
  return isNew || !isSameSet(askFirst, kept) ? { askFirst } : {};
}
