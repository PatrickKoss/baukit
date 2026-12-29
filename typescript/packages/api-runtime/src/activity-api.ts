import {
  isBoolean,
  isNonEmptyString,
  isRecord,
  isSafeInteger,
  isString,
  nullable,
} from '@baukit/type-guards';

import { isMissingOr, isTime, parsedAnswer } from './answer.js';
import type { ApiRequestInit, FetchImplementation } from './index.js';

export interface ActivityActor {
  /** `self`, `member`, `former_member`, `support` or `system`. A newer server can send others. */
  readonly kind: string;
  /** Only for a member. */
  readonly label?: string;
}

/** The credential the signed-in person acted with. */
export interface ActivityVia {
  /** `session`, `api_token`, `oauth_client` or `system`. A newer server can send others. */
  readonly kind: string;
  readonly id?: string;
  /** Missing after the token or agent is deleted, as is `active`. */
  readonly label?: string;
  readonly active?: boolean;
}

export interface ActivityTarget {
  readonly kind: string;
  readonly id?: string;
  /** Missing after the object is deleted. */
  readonly label?: string;
}

export interface ActivityDecision {
  /** `approved` or `rejected`. A newer server can send others. */
  readonly answer: string;
  readonly pendingActionId: string;
}

export interface ActivityEntry {
  readonly id: string;
  readonly occurredAt: string;
  /** The code of the action, such as `item.deleted`. */
  readonly action: string;
  /** `denied` for a refused action. */
  readonly outcome: string;
  readonly actor: ActivityActor;
  readonly via?: ActivityVia;
  readonly target?: ActivityTarget;
  /** What the person answered to a token or agent that had to ask first. */
  readonly decision?: ActivityDecision;
  /** How many objects or repeats the entry stands for, at least 1. */
  readonly count: number;
}

export interface ActivityPage {
  readonly items: readonly ActivityEntry[];
  readonly nextCursor: string | null;
}

/** The person without a token or agent, or one token or agent. */
export type ActivityDoneBy =
  { readonly kind: 'session' } | { readonly kind: 'credential'; readonly id: string };

export interface ActivityQuery {
  /** Start in epoch milliseconds, included. */
  readonly from: number;
  /** End in epoch milliseconds, excluded, at most 92 days after `from`. */
  readonly to: number;
  /** At most 32 codes. `undefined` for every action. */
  readonly actions?: readonly string[] | undefined;
  readonly doneBy?: ActivityDoneBy | undefined;
  readonly cursor?: string | undefined;
}

export interface ActivityClient {
  /** One page of the feed, newest first. */
  readonly page: (query: ActivityQuery, init?: ApiRequestInit) => Promise<ActivityPage>;
}

function isNamed(value: unknown): value is Record<string, unknown> {
  return (
    isRecord(value) && isNonEmptyString(value['kind']) && isMissingOr(isString, value['label'])
  );
}

function isVia(value: unknown): boolean {
  return (
    isNamed(value) &&
    isMissingOr(isNonEmptyString, value['id']) &&
    isMissingOr(isBoolean, value['active'])
  );
}

function isTarget(value: unknown): boolean {
  return isNamed(value) && isMissingOr(isNonEmptyString, value['id']);
}

function isDecision(value: unknown): boolean {
  return (
    isRecord(value) &&
    isNonEmptyString(value['answer']) &&
    isNonEmptyString(value['pendingActionId'])
  );
}

function isCount(value: unknown): boolean {
  return isSafeInteger(value) && value >= 1;
}

function isEntry(value: unknown): value is ActivityEntry {
  return (
    isRecord(value) &&
    isNonEmptyString(value['id']) &&
    isTime(value['occurredAt']) &&
    isNonEmptyString(value['action']) &&
    isNonEmptyString(value['outcome']) &&
    isNamed(value['actor']) &&
    isMissingOr(isVia, value['via']) &&
    isMissingOr(isTarget, value['target']) &&
    isMissingOr(isDecision, value['decision']) &&
    isCount(value['count'])
  );
}

const isCursor = nullable(isNonEmptyString);

export function isActivityPage(value: unknown): value is ActivityPage {
  return (
    isRecord(value) &&
    Array.isArray(value['items']) &&
    value['items'].every(isEntry) &&
    isCursor(value['nextCursor'])
  );
}

function doneByParameter(doneBy: ActivityDoneBy): readonly [string, string] {
  return doneBy.kind === 'session' ? ['via', 'session'] : ['viaId', doneBy.id];
}

function path({ from, to, actions = [], doneBy, cursor }: ActivityQuery): string {
  const parameters: readonly (readonly [string, string])[] = [
    ['from', new Date(from).toISOString()],
    ['to', new Date(to).toISOString()],
    ...actions.map((action) => ['action', action] as const),
    ...(doneBy === undefined ? [] : [doneByParameter(doneBy)]),
    ...(cursor === undefined ? [] : [['cursor', cursor] as const]),
  ];
  return `/me/activity?${parameters
    .map(([name, value]) => `${name}=${encodeURIComponent(value)}`)
    .join('&')}`;
}

/**
 * Reads what happened in the account of the signed-in person. Pass the `fetch` of a runtime with
 * `sessionSubject`, so that no request goes out with the token of another account.
 */
export function createActivityClient(fetch: FetchImplementation): ActivityClient {
  return {
    page: (query, init) => parsedAnswer(fetch(path(query), init), isActivityPage, 'activity'),
  };
}
