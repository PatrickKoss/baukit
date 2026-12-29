import {
  isBoolean,
  isNonEmptyString,
  isOneOf,
  isRecord,
  isString,
  isStringArray,
} from '@baukit/type-guards';

import { isMissingOr, isTime, parsedAnswer } from './answer.js';
import { limitResetAt } from './credential-limits.js';
import { isApiError, type ApiRequestInit, type FetchImplementation } from './index.js';
import {
  parsedChange,
  press,
  UnreadableChangeError,
  type AgentGrant,
  type ApiToken,
} from './permissions-api.js';
import { agentName } from './permissions.js';
import { requestFailure, type RequestFailure } from './request-failure.js';

const HTTP_NOT_FOUND = 404;
const SHOWN_ANSWERS = 5;

/** `done` is approved. `cancelled` ended without an answer. */
export const PENDING_ACTION_STATES = ['pending', 'done', 'rejected', 'cancelled'] as const;

export type PendingActionState = (typeof PENDING_ACTION_STATES)[number];

/** Something that an agent or API token wants to do and that waits for the person. */
export interface PendingAction {
  readonly id: string;
  /** The code of the action, such as `item.delete`. A newer server can send others. */
  readonly kind: string;
  readonly permissions: readonly string[];
  /** `api_token` or `oauth_client`. */
  readonly via: string;
  /** The ID of the token or the grant that asked. */
  readonly viaId?: string;
  readonly state: PendingActionState;
  readonly createdAt: string;
  readonly expiresAt: string;
  readonly decidedAt?: string;
  /** Only while it is pending. Without `name` the object is gone. */
  readonly target?: { readonly id: string; readonly name?: string };
  /** The object changed or went after the question, so an approval fails with `action_outdated`. */
  readonly outdated?: boolean;
  /** Set when an approved send did not go out. */
  readonly refusedSend?: { readonly at: string; readonly code: string };
}

/**
 * Each answer counts as a press: it goes out although network failures hold the origin, so call it only
 * for a person who pressed a button. An action runs at most once, also when two devices approve it.
 */
export interface PendingActionsClient {
  /** The waiting actions first, then the newest ones first. */
  readonly list: (init?: ApiRequestInit) => Promise<readonly PendingAction[]>;
  readonly approve: (id: string) => Promise<PendingAction>;
  readonly reject: (id: string) => Promise<PendingAction>;
}

const isState = isOneOf(PENDING_ACTION_STATES);

function isTarget(value: unknown): boolean {
  return isRecord(value) && isNonEmptyString(value['id']) && isMissingOr(isString, value['name']);
}

function isRefusedSend(value: unknown): boolean {
  return isRecord(value) && isTime(value['at']) && isNonEmptyString(value['code']);
}

function isPendingAction(value: unknown): value is PendingAction {
  return (
    isRecord(value) &&
    isNonEmptyString(value['id']) &&
    isNonEmptyString(value['kind']) &&
    isStringArray(value['permissions']) &&
    isNonEmptyString(value['via']) &&
    isMissingOr(isNonEmptyString, value['viaId']) &&
    isState(value['state']) &&
    isTime(value['createdAt']) &&
    isTime(value['expiresAt']) &&
    isMissingOr(isTime, value['decidedAt']) &&
    isMissingOr(isTarget, value['target']) &&
    isMissingOr(isBoolean, value['outdated']) &&
    isMissingOr(isRefusedSend, value['refusedSend'])
  );
}

function isPendingActionList(value: unknown): value is readonly PendingAction[] {
  return Array.isArray(value) && value.every(isPendingAction);
}

/**
 * Reads and answers what agents and API tokens asked the signed-in person. Pass the `fetch` of a
 * runtime with `sessionSubject`, so that no request goes out with the token of another account.
 */
export function createPendingActionsClient(fetch: FetchImplementation): PendingActionsClient {
  const answer = (id: string, verb: 'approve' | 'reject'): Promise<PendingAction> =>
    parsedChange(
      fetch(`/pending-actions/${encodeURIComponent(id)}/${verb}`, press('POST')),
      isPendingAction,
    );
  return {
    list: (init) =>
      parsedAnswer(fetch('/pending-actions', init), isPendingActionList, 'pending actions'),
    approve: (id) => answer(id, 'approve'),
    reject: (id) => answer(id, 'reject'),
  };
}

/** The state at `now`. A waiting action whose time is over counts as `cancelled`. */
export function pendingActionState(
  { state, expiresAt }: Pick<PendingAction, 'state' | 'expiresAt'>,
  now: number = Date.now(),
): PendingActionState {
  return state === 'pending' && Date.parse(expiresAt) <= now ? 'cancelled' : state;
}

/** Every waiting action, and after them the last five that have ended. */
export function shownPendingActions(
  actions: readonly PendingAction[],
  now: number = Date.now(),
): readonly PendingAction[] {
  const waits = (action: PendingAction): boolean => pendingActionState(action, now) === 'pending';
  const endedAt = ({ decidedAt, expiresAt }: PendingAction): number =>
    Date.parse(decidedAt ?? expiresAt);
  const ended = actions
    .filter((action) => !waits(action))
    .sort((left, right) => endedAt(right) - endedAt(left));
  return [...actions.filter(waits), ...ended.slice(0, SHOWN_ANSWERS)];
}

/** The name of the token or agent that asked, or `undefined` when it is not in the lists. */
export function askedBy(
  { via, viaId }: Pick<PendingAction, 'via' | 'viaId'>,
  tokens: readonly ApiToken[],
  agents: readonly AgentGrant[],
): string | undefined {
  if (via === 'api_token') return tokens.find(({ id }) => id === viaId)?.name;
  const agent = agents.find(({ id }) => id === viaId);
  return agent === undefined ? undefined : agentName(agent);
}

/**
 * Why an answer failed, for a translated text. Load the list again after every failure.
 *
 * - `already_approved`, `already_rejected`: answered before, perhaps on another device.
 * - `no_longer_waits`: it expired, or the token or agent lost its access.
 * - `action_outdated`: the object changed after the question. Nothing ran.
 * - `daily_limit_reached`: nothing ran, and the action still waits. `resetAt` is in epoch milliseconds.
 * - `not_allowed`: the person may not do this at the moment. Nothing ran, and the action still waits.
 * - `no_answer`: the server may have done it. Another try is safe, because an action runs only once.
 */
export type PendingActionFailure =
  | {
      readonly code:
        'already_approved' | 'already_rejected' | 'no_longer_waits' | 'action_outdated';
    }
  | { readonly code: 'daily_limit_reached'; readonly resetAt: number }
  | RequestFailure;

function decidedFailure(state: unknown): PendingActionFailure {
  if (state === 'done') return { code: 'already_approved' };
  return { code: state === 'rejected' ? 'already_rejected' : 'no_longer_waits' };
}

/** Sorts the error of a `PendingActionsClient` call. Never show `error.message` to a person. */
export function pendingActionFailure(error: unknown): PendingActionFailure {
  if (error instanceof UnreadableChangeError) return { code: 'no_answer' };
  if (!isApiError(error)) return requestFailure(error);
  switch (error.code) {
    case 'action_decided':
      return decidedFailure(error.details['state']);
    case 'action_outdated':
      return { code: 'action_outdated' };
    case 'grant_limit_reached':
      return { code: 'daily_limit_reached', resetAt: limitResetAt(error.details) };
    default:
      return error.status === HTTP_NOT_FOUND ? { code: 'no_longer_waits' } : requestFailure(error);
  }
}
