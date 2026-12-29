import { addCivilDays, civilDateForInstant, isCivilDate } from '@baukit/localization-core';
import { isNonEmptyString, isRecord } from '@baukit/type-guards';

import { isActivityPage, type ActivityEntry, type ActivityPage } from './activity-api.js';
import { isMissingOr, isTime, parsedAnswer } from './answer.js';
import {
  isApiError,
  isApiUnavailableError,
  type ApiRequestInit,
  type FetchImplementation,
} from './index.js';
import { startOfDay } from './local-day.js';
import { requestFailure, type RequestFailure } from './request-failure.js';

/** The longest period of one request, and how long the archive keeps an entry. */
export const MAX_ARCHIVE_DAYS = 400;

/** Older entries are in the archive and no longer in the feed. */
const FEED_DAYS = 92;
const DAY_MS = 86_400_000;
const QUEUED_CHECK_MS = 30_000;
const HTTP_NOT_FOUND = 404;
const REQUESTS_PATH = '/me/activity/archive-requests';

/** A request of the signed-in person for archived entries. */
export interface ArchiveRequest {
  readonly id: string;
  /** Start of the period, included. */
  readonly from: string;
  /** End of the period, excluded. */
  readonly to: string;
  readonly createdAt: string;
  /** Read it with `archiveRequestState`, because a newer server can send others. */
  readonly state: string;
  /** Only while the result is ready. */
  readonly expiresAt?: string;
}

/** A period in epoch milliseconds, without its end. */
export interface ArchivePeriod {
  readonly from: number;
  readonly to: number;
}

export interface ActivityArchiveClient {
  /** The requests of the last 30 days, newest first. */
  readonly requests: (init?: ApiRequestInit) => Promise<readonly ArchiveRequest[]>;
  readonly request: (period: ArchivePeriod, init?: ApiRequestInit) => Promise<ArchiveRequest>;
  /** One page of a ready result, newest first. A page without entries can still have a next one. */
  readonly result: (
    id: string,
    cursor: string | undefined,
    init?: ApiRequestInit,
  ) => Promise<ActivityPage>;
}

function isArchiveRequest(value: unknown): value is ArchiveRequest {
  return (
    isRecord(value) &&
    isNonEmptyString(value['id']) &&
    isTime(value['from']) &&
    isTime(value['to']) &&
    isTime(value['createdAt']) &&
    isNonEmptyString(value['state']) &&
    isMissingOr(isTime, value['expiresAt'])
  );
}

function isRequestList(value: unknown): value is { readonly items: readonly ArchiveRequest[] } {
  return isRecord(value) && Array.isArray(value['items']) && value['items'].every(isArchiveRequest);
}

/**
 * Asks for archived entries of the signed-in person and reads them. Only a backend that mounts the
 * archive routes answers. Pass the `fetch` of a runtime with `sessionSubject`.
 */
export function createActivityArchiveClient(fetch: FetchImplementation): ActivityArchiveClient {
  return {
    requests: async (init) => {
      const answer = fetch(REQUESTS_PATH, init);
      return (await parsedAnswer(answer, isRequestList, 'archive requests')).items;
    },
    request: ({ from, to }, init) =>
      parsedAnswer(
        fetch(REQUESTS_PATH, {
          ...init,
          method: 'POST',
          headers: { 'content-type': 'application/json' },
          body: JSON.stringify({
            from: new Date(from).toISOString(),
            to: new Date(to).toISOString(),
          }),
        }),
        isArchiveRequest,
        'archive request',
      ),
    result: (id, cursor, init) => {
      const query = cursor === undefined ? '' : `?cursor=${encodeURIComponent(cursor)}`;
      const path = `${REQUESTS_PATH}/${encodeURIComponent(id)}/result${query}`;
      return parsedAnswer(fetch(path, init), isActivityPage, 'archive result');
    },
  };
}

const KNOWN_STATES = ['queued', 'ready', 'failed', 'expired'] as const;

/** `other` is a state that this version does not know. */
export type ArchiveRequestState = (typeof KNOWN_STATES)[number] | 'other';

export function archiveRequestState({ state }: Pick<ArchiveRequest, 'state'>): ArchiveRequestState {
  return KNOWN_STATES.find((known) => known === state) ?? 'other';
}

/**
 * After how many milliseconds to read the list again, because a request gets ready or a result
 * expires, at most a day. `undefined` when neither happens. The server decides about both, not the clock of the device.
 */
export function nextArchiveCheck(
  requests: readonly ArchiveRequest[],
  now: number = Date.now(),
): number | undefined {
  if (requests.some((request) => archiveRequestState(request) === 'queued')) return QUEUED_CHECK_MS;
  const ends = requests.flatMap((request) =>
    archiveRequestState(request) === 'ready' && request.expiresAt !== undefined
      ? [Date.parse(request.expiresAt)]
      : [],
  );
  if (ends.length === 0) return undefined;
  return Math.min(DAY_MS, Math.max(QUEUED_CHECK_MS, Math.min(...ends) - now));
}

/** Two local days such as `2026-01-31`. Both belong to the period. */
export interface ArchivePeriodForm {
  readonly from: string;
  readonly to: string;
}

/**
 * The period of a page address, when both of its days exist. Otherwise all days whose entries are only
 * in the archive.
 */
export function initialArchivePeriod(
  address: { readonly from?: string | undefined; readonly to?: string | undefined },
  timeZone: string,
  now: number = Date.now(),
): ArchivePeriodForm {
  const { from, to } = address;
  if (from !== undefined && to !== undefined && isCivilDate(from) && isCivilDate(to)) {
    return { from, to };
  }
  const today = civilDateForInstant(now, timeZone);
  return { from: addCivilDays(today, -MAX_ARCHIVE_DAYS), to: addCivilDays(today, -FEED_DAYS) };
}

/** Which day to correct. `reversed`: the last day is before the first. */
export type ArchivePeriodProblem =
  | { readonly field: 'from' | 'to'; readonly code: 'invalid' }
  | { readonly field: 'to'; readonly code: 'reversed' | 'too_long' };

export type ArchivePeriodPlan =
  | { readonly status: 'ready'; readonly period: ArchivePeriod }
  | { readonly status: 'refused'; readonly problem: ArchivePeriodProblem };

export function planArchivePeriod(form: ArchivePeriodForm, timeZone: string): ArchivePeriodPlan {
  const firstDay = form.from.trim();
  const lastDay = form.to.trim();
  if (!isCivilDate(firstDay)) {
    return { status: 'refused', problem: { field: 'from', code: 'invalid' } };
  }
  if (!isCivilDate(lastDay)) {
    return { status: 'refused', problem: { field: 'to', code: 'invalid' } };
  }
  const from = startOfDay(firstDay, timeZone);
  const to = startOfDay(addCivilDays(lastDay, 1), timeZone);
  if (from >= to) return { status: 'refused', problem: { field: 'to', code: 'reversed' } };
  if (to - from > MAX_ARCHIVE_DAYS * DAY_MS) {
    return { status: 'refused', problem: { field: 'to', code: 'too_long' } };
  }
  return { status: 'ready', period: { from, to } };
}

export interface ArchivePart {
  readonly entries: readonly ActivityEntry[];
  /** The cursor of the next part. `undefined` at the end of the result. */
  readonly next: string | undefined;
}

/** Reads the next entries of a result and passes over pages without entries. */
export async function readArchiveResult(
  client: Pick<ActivityArchiveClient, 'result'>,
  id: string,
  cursor: string | undefined,
  init?: ApiRequestInit,
): Promise<ArchivePart> {
  let page = await client.result(id, cursor, init);
  while (page.items.length === 0 && page.nextCursor !== null) {
    page = await client.result(id, page.nextCursor, init);
  }
  return { entries: page.items, next: page.nextCursor ?? undefined };
}

/** Whether a result expired or was deleted, so that trying again does not help. */
export function isArchiveResultGone(error: unknown): boolean {
  return isApiError(error) && error.status === HTTP_NOT_FOUND;
}

/**
 * Why a request was not made. `retryAt` is in epoch milliseconds, if known.
 *
 * - `sign_in_again`: the last sign-in is too long ago. Start one with `freshLogin`.
 * - `already_open`: another request of the account is not finished.
 * - `limit`: the account made too many requests in 30 days.
 * - `later`: the runtime holds the route after a refusal and sends nothing before `retryAt`. The hold is
 *   shorter than a long `Retry-After`, so keep the time of a `limit` while it lasts.
 */
export type ArchiveRequestFailure =
  | RequestFailure
  | { readonly code: 'sign_in_again' | 'already_open' }
  | { readonly code: 'limit'; readonly retryAt: number | undefined }
  | { readonly code: 'later'; readonly retryAt: number };

/** Sorts the error of `request`. Never show `error.message` to a person. */
export function archiveRequestFailure(
  error: unknown,
  now: number = Date.now(),
): ArchiveRequestFailure {
  if (isApiUnavailableError(error) && error.scope === 'route') {
    return { code: 'later', retryAt: error.retryAt };
  }
  if (isApiError(error, 'recent_sign_in_required')) return { code: 'sign_in_again' };
  if (isApiError(error, 'activity_request_open')) return { code: 'already_open' };
  if (isApiError(error, 'activity_request_limit')) {
    const { retryAfterMs } = error;
    return { code: 'limit', retryAt: retryAfterMs === undefined ? undefined : now + retryAfterMs };
  }
  return requestFailure(error);
}
