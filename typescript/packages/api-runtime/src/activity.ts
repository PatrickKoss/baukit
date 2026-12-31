import { addCivilDays, civilDateForInstant } from '@baukit/localization-core';

import type { ActivityClient, ActivityEntry } from './activity-api.js';
import type { ActivitySearch } from './activity-search.js';
import type { ApiRequestInit } from './index.js';
import { startOfDay } from './local-day.js';
import { agentName } from './permissions.js';
import { requestFailure, type RequestFailure } from './request-failure.js';

export {
  createActivityClient,
  type ActivityActor,
  type ActivityClient,
  type ActivityDecision,
  type ActivityDoneBy,
  type ActivityEntry,
  type ActivityPage,
  type ActivityQuery,
  type ActivityTarget,
  type ActivityVia,
} from './activity-api.js';
export {
  archiveRequestFailure,
  archiveRequestState,
  createActivityArchiveClient,
  initialArchivePeriod,
  isArchiveResultGone,
  MAX_ARCHIVE_DAYS,
  nextArchiveCheck,
  planArchivePeriod,
  readArchiveResult,
  type ActivityArchiveClient,
  type ArchivePart,
  type ArchivePeriod,
  type ArchivePeriodForm,
  type ArchivePeriodPlan,
  type ArchivePeriodProblem,
  type ArchiveRequest,
  type ArchiveRequestFailure,
  type ArchiveRequestState,
} from './activity-archive.js';
export {
  ACTIVITY_PERIODS,
  activityCredentials,
  EMPTY_ACTIVITY_FORM,
  hasActivityFilter,
  MAX_ACTIVITY_ACTIONS,
  planActivitySearch,
  type ActivityAction,
  type ActivityCredential,
  type ActivityForm,
  type ActivityPeriod,
  type ActivityPlan,
  type ActivitySearch,
  type ActivityTextMatch,
} from './activity-search.js';

/** The server deletes older entries. */
export const ACTIVITY_RETENTION_DAYS = 400;

const LONGEST_REQUEST_MS = 92 * 86_400_000;

/** Where the next request goes on. Keep it for the next call of `readActivity`. */
export interface ActivityPosition {
  /** The start of the whole period, in epoch milliseconds. */
  readonly from: number;
  /** The end of the part that is read now. */
  readonly to: number;
  readonly cursor: string | undefined;
}

/**
 * The newest entries of a period. The days are local days, and today is one of them. The period ends
 * with today, so that a device clock that is a little behind hides nothing.
 */
export function firstActivityPosition(
  { period }: Pick<ActivitySearch, 'period'>,
  timeZone: string,
  now: number = Date.now(),
): ActivityPosition {
  const today = civilDateForInstant(now, timeZone);
  const days = period === 'all' ? ACTIVITY_RETENTION_DAYS : period - 1;
  return {
    from: startOfDay(addCivilDays(today, -days), timeZone),
    to: startOfDay(addCivilDays(today, 1), timeZone),
    cursor: undefined,
  };
}

export interface ActivityPart {
  readonly entries: readonly ActivityEntry[];
  /** `undefined` when the period has no more entries. */
  readonly next: ActivityPosition | undefined;
}

function following(
  { from, to }: ActivityPosition,
  start: number,
  cursor: string | null,
): ActivityPosition | undefined {
  if (cursor !== null) return { from, to, cursor };
  return start > from ? { from, to: start, cursor: undefined } : undefined;
}

/**
 * Reads the next entries, newest first. One request covers at most 92 days. A part without entries
 * leads to the next older one, so the result is empty only when the period has no more. After a
 * failure call it again with the same position.
 */
export async function readActivity(
  client: ActivityClient,
  { actions, doneBy }: ActivitySearch,
  position: ActivityPosition,
  init?: ApiRequestInit,
): Promise<ActivityPart> {
  let next: ActivityPosition | undefined = position;
  while (next !== undefined) {
    const { to, cursor }: ActivityPosition = next;
    const from = Math.max(position.from, to - LONGEST_REQUEST_MS);
    const page = await client.page({ from, to, actions, doneBy, cursor }, init);
    next = following(next, from, page.nextCursor);
    if (page.items.length > 0) return { entries: page.items, next };
  }
  return { entries: [], next: undefined };
}

export interface ActivityDay {
  /** A local day such as `2026-12-25`. */
  readonly date: string;
  readonly entries: readonly ActivityEntry[];
}

/** Puts entries that are sorted newest first under their local days. */
export function groupActivityByDay(
  entries: readonly ActivityEntry[],
  timeZone: string,
): readonly ActivityDay[] {
  const days: { readonly date: string; readonly entries: ActivityEntry[] }[] = [];
  let dayStart = Infinity;
  for (const entry of entries) {
    const time = Date.parse(entry.occurredAt);
    const day = days.at(-1);
    if (day !== undefined && time >= dayStart) {
      day.entries.push(entry);
      continue;
    }
    const date = civilDateForInstant(time, timeZone);
    dayStart = startOfDay(date, timeZone);
    days.push({ date, entries: [entry] });
  }
  return days;
}

/**
 * Who did it, for a translated text.
 *
 * - `me`: the signed-in person, without a token or agent.
 * - `me_other_way`: the person, by a kind of credential that this version does not know.
 * - `my_token`, `my_agent`: a token or agent of the person. Without `name` it is deleted.
 * - `member`: another member of an organization. Without `name` the server knows none.
 * - `other`: a kind of actor that this version does not know.
 */
export type ActivityDoer =
  | {
      readonly kind: 'my_token' | 'my_agent' | 'member';
      readonly name: string | undefined;
    }
  | { readonly kind: 'me' | 'me_other_way' | 'former_member' | 'support' | 'system' | 'other' };

/** The parts of the sentence about one entry. */
export interface ActivityParts {
  readonly doer: ActivityDoer;
  /** The action code. A newer server can send one that has no text yet. */
  readonly action: string;
  /** The name of the object, if it still has one. */
  readonly target: string | undefined;
  readonly count: number;
  readonly denied: boolean;
  /** What the person answered to a token or agent that had to ask first. */
  readonly answer: 'approved' | 'rejected' | undefined;
  readonly occurredAt: string;
}

function nameOf(label: string | undefined): string | undefined {
  return label === undefined || label.trim() === '' ? undefined : label;
}

function ownDoer(via: ActivityEntry['via']): ActivityDoer {
  const name = nameOf(via?.label);
  switch (via?.kind) {
    case 'api_token':
      return { kind: 'my_token', name };
    case 'oauth_client':
      return { kind: 'my_agent', name: name === undefined ? name : agentName({ clientId: name }) };
    case 'system':
      return { kind: 'system' };
    case 'session':
    case undefined:
      return { kind: 'me' };
    default:
      return { kind: 'me_other_way' };
  }
}

function doer({ actor, via }: ActivityEntry): ActivityDoer {
  switch (actor.kind) {
    case 'self':
      return ownDoer(via);
    case 'member':
      return { kind: 'member', name: nameOf(actor.label) };
    case 'former_member':
    case 'support':
    case 'system':
      return { kind: actor.kind };
    default:
      return { kind: 'other' };
  }
}

function answerOf({ decision }: ActivityEntry): ActivityParts['answer'] {
  const answer = decision?.answer;
  return answer === 'approved' || answer === 'rejected' ? answer : undefined;
}

export function activityParts(entry: ActivityEntry): ActivityParts {
  return {
    doer: doer(entry),
    action: entry.action,
    target: nameOf(entry.target?.label),
    count: entry.count,
    denied: entry.outcome === 'denied',
    answer: answerOf(entry),
    occurredAt: entry.occurredAt,
  };
}

/** Why the feed could not be read, for a translated text. `no_answer` also stands for offline. */
export type ActivityFailure = RequestFailure;

/** Sorts the error of `readActivity`. Never show `error.message` to a person. */
export function activityFailure(error: unknown): ActivityFailure {
  return requestFailure(error);
}
