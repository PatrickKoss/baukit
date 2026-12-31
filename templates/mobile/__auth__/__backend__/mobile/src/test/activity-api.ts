import type { RefusalAnswer, SuccessAnswer } from '@baukit/api-runtime/testing';

import type { paths } from '../../../generated/openapi';
import { refusal } from './permissions-api';

type Page = SuccessAnswer<paths, 'GET /me/activity'>;

/** An entry as `GET /me/activity` sends it. */
export type SentEntry = Page['body']['items'][number];

const HTTP_OK = 200;
const HTTP_BAD_REQUEST = 400;
const LONGEST_PERIOD_MS = 92 * 86_400_000;
const MAX_ACTIONS = 32;

function isRefused(query: URLSearchParams, from: number, to: number): boolean {
  return (
    !(from < to && to - from <= LONGEST_PERIOD_MS) ||
    query.getAll('action').length > MAX_ACTIONS ||
    (query.has('via') && (query.has('viaId') || query.get('via') !== 'session'))
  );
}

function matches({ action, actor, via }: SentEntry, query: URLSearchParams): boolean {
  const actions = query.getAll('action');
  const viaId = query.get('viaId');
  return (
    (actions.length === 0 || actions.includes(action)) &&
    (viaId === null || via?.id === viaId) &&
    (!query.has('via') || (actor.kind === 'self' && via?.kind === 'session'))
  );
}

/** Answers `GET /me/activity` like the server. `entries` are sorted newest first. */
export function activityAnswer(
  entries: readonly SentEntry[],
  pageSize = 50,
): (query: URLSearchParams) => Page | RefusalAnswer {
  return (query) => {
    const [from, to] = [query.get('from'), query.get('to')].map((time) => Date.parse(time ?? ''));
    if (from === undefined || to === undefined || isRefused(query, from, to)) {
      return refusal(HTTP_BAD_REQUEST, 'validation_failed');
    }
    const found = entries.filter((entry) => {
      const time = Date.parse(entry.occurredAt);
      return time >= from && time < to && matches(entry, query);
    });
    const start = Number(query.get('cursor') ?? 0);
    const end = start + pageSize;
    return {
      status: HTTP_OK,
      body: {
        items: found.slice(start, end),
        nextCursor: end < found.length ? String(end) : null,
      },
    };
  };
}
