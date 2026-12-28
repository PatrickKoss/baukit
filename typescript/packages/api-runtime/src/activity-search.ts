import type { ActivityDoneBy } from './activity-api.js';
import { agentName, type AgentGrant, type ApiToken } from './permissions.js';

/** The server refuses a request with more action codes. */
export const MAX_ACTIVITY_ACTIONS = 32;

/** In days, or everything the server still has. */
export const ACTIVITY_PERIODS = [7, 30, 90, 'all'] as const;

export type ActivityPeriod = (typeof ACTIVITY_PERIODS)[number];

/** An action code with its translated text and the kind it is listed under. */
export interface ActivityAction {
  readonly code: string;
  readonly kind: string;
  readonly label: string;
}

/** A token or agent that a person can choose under "Done by". */
export interface ActivityCredential {
  readonly id: string;
  readonly name: string;
  readonly active: boolean;
}

/** What the person chose on the page. `undefined` stands for no limit. */
export interface ActivityForm {
  readonly period: ActivityPeriod;
  readonly kind: string | undefined;
  readonly doneBy: ActivityDoneBy | undefined;
  readonly text: string;
}

/** Everything, so that an empty answer means that nothing happened yet. */
export const EMPTY_ACTIVITY_FORM: ActivityForm = {
  period: 'all',
  kind: undefined,
  doneBy: undefined,
  text: '',
};

/** What to ask the server for. It never holds the text of the form. */
export interface ActivitySearch {
  readonly period: ActivityPeriod;
  readonly actions: readonly string[] | undefined;
  readonly doneBy: ActivityDoneBy | undefined;
}

/**
 * How the text was read. The server cannot search for "this action or that token", so actions win.
 *
 * - `actions`: it is part of the texts of these actions.
 * - `credential`: no action has it, and it is part of the name of this one token or agent.
 */
export type ActivityTextMatch =
  | { readonly kind: 'actions'; readonly actions: readonly ActivityAction[] }
  | { readonly kind: 'credential'; readonly credential: ActivityCredential };

/**
 * - `no_match`: nothing can be found, so no request is needed.
 * - `too_many_actions`: more than 32 actions match. Ask for a longer text.
 * - `several_credentials`: ask the person to choose one of them under "Done by".
 */
export type ActivityPlan =
  | {
      readonly status: 'ready';
      readonly search: ActivitySearch;
      readonly match: ActivityTextMatch | undefined;
    }
  | { readonly status: 'no_match' | 'too_many_actions' }
  | {
      readonly status: 'several_credentials';
      readonly credentials: readonly ActivityCredential[];
    };

/** The tokens and agents of the account, also the ones that no longer work. */
export function activityCredentials(
  tokens: readonly ApiToken[],
  grants: readonly AgentGrant[],
): readonly ActivityCredential[] {
  return [
    ...tokens.map(({ id, name, active }) => ({ id, name, active })),
    ...grants.map((grant) => ({ id: grant.id, name: agentName(grant), active: grant.active })),
  ];
}

/** Upper and lower case, accents and the two ways to write an umlaut make no difference. */
function folded(text: string): string {
  return text.normalize('NFD').replace(/\p{M}/gu, '').toLowerCase().replaceAll('ß', 'ss');
}

function matcher(text: string): (candidate: string) => boolean {
  const words = folded(text)
    .split(/\s+/u)
    .filter((word) => word !== '');
  return (candidate) => {
    const where = folded(candidate);
    return words.every((word) => where.includes(word));
  };
}

function choosable(
  credentials: readonly ActivityCredential[],
  doneBy: ActivityDoneBy | undefined,
): readonly ActivityCredential[] {
  if (doneBy === undefined) return credentials;
  return doneBy.kind === 'session' ? [] : credentials.filter(({ id }) => id === doneBy.id);
}

function planned(
  form: ActivityForm,
  actions: readonly ActivityAction[] | undefined,
  match: ActivityTextMatch | undefined,
): ActivityPlan {
  if (actions?.length === 0) return { status: 'no_match' };
  if (actions !== undefined && actions.length > MAX_ACTIVITY_ACTIONS) {
    return { status: 'too_many_actions' };
  }
  const doneBy =
    match?.kind === 'credential'
      ? ({ kind: 'credential', id: match.credential.id } as const)
      : form.doneBy;
  const search = { period: form.period, actions: actions?.map(({ code }) => code), doneBy };
  return { status: 'ready', search, match };
}

/**
 * Turns the form into a search. The text is compared here, with the texts of `known` and the names
 * of `credentials`, and does not leave the device.
 */
export function planActivitySearch(
  form: ActivityForm,
  known: readonly ActivityAction[],
  credentials: readonly ActivityCredential[],
): ActivityPlan {
  const ofKind =
    form.kind === undefined ? undefined : known.filter(({ kind }) => kind === form.kind);
  if (form.text.trim() === '') return planned(form, ofKind, undefined);
  const matches = matcher(form.text);
  const actions = (ofKind ?? known).filter(({ label }) => matches(label));
  if (actions.length > 0) return planned(form, actions, { kind: 'actions', actions });
  const named = choosable(credentials, form.doneBy).filter(({ name }) => matches(name));
  const [credential] = named;
  if (credential === undefined) return { status: 'no_match' };
  if (named.length > 1) return { status: 'several_credentials', credentials: named };
  return planned(form, ofKind, { kind: 'credential', credential });
}

/** Whether the form leaves entries out. Without a filter, an empty feed has no entry at all. */
export function hasActivityFilter({ period, kind, doneBy, text }: ActivityForm): boolean {
  return period !== 'all' || kind !== undefined || doneBy !== undefined || text.trim() !== '';
}
