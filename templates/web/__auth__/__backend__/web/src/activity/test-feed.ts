import { FakeApi } from '../permissions/test-api';

interface Entry {
  readonly occurredAt: string;
  readonly [field: string]: unknown;
}

export const FEED = 'GET /me/activity';

/** An entry of the signed-in person about an item, at local noon some days ago. */
export function feedEntry(
  id: string,
  daysAgo = 0,
  entry: Readonly<Record<string, unknown>> = {},
): Entry {
  const occurredAt = new Date();
  occurredAt.setHours(12, 0, 0, 0);
  occurredAt.setDate(occurredAt.getDate() - daysAgo);
  return {
    id,
    occurredAt: occurredAt.toISOString(),
    action: 'item.created',
    outcome: 'succeeded',
    actor: { kind: 'self' },
    via: { kind: 'session' },
    target: { kind: 'item', label: id },
    count: 1,
    ...entry,
  };
}

/** Answers each request with the entries of its period, as the server does. */
export function answerFeed(
  api: FakeApi,
  items: readonly Entry[],
  nextCursor: string | null = null,
): void {
  api.set(FEED, {
    status: 200,
    bodyFor: (query) => {
      const inPeriod = items.filter(
        ({ occurredAt }) =>
          Date.parse(occurredAt) >= Date.parse(query.get('from') ?? '') &&
          Date.parse(occurredAt) < Date.parse(query.get('to') ?? ''),
      );
      return { items: inPeriod, nextCursor: inPeriod.length === 0 ? null : nextCursor };
    },
  });
}

/** The API of an account with these entries on its first page. */
export function apiWithFeed(items: readonly Entry[], nextCursor: string | null = null): FakeApi {
  const api = new FakeApi();
  answerFeed(api, items, nextCursor);
  return api;
}
