import { FakeApi, type Body } from '../permissions/test-api';

type Entry = Body<'GET /me/activity'>['items'][number];

export const FEED = 'GET /me/activity';

/** An entry of the signed-in person about an item, at local noon some days ago. */
export function feedEntry(
  id: string,
  daysAgo = 0,
  entry: Partial<Entry> = {},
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

/** An entry of another server version, which the API document of this one does not describe. */
export const foreignEntry = (id: string, fields: Readonly<Record<string, unknown>>): Entry => ({
  ...feedEntry(id),
  ...fields,
});

/** Answers each request with the entries of its period, as the server does. */
export function answerFeed(
  api: FakeApi,
  items: readonly Entry[],
  nextCursor: string | null = null,
): void {
  api.set(FEED, (query) => {
    const inPeriod = items.filter(
      ({ occurredAt }) =>
        Date.parse(occurredAt) >= Date.parse(query.get('from') ?? '') &&
        Date.parse(occurredAt) < Date.parse(query.get('to') ?? ''),
    );
    return {
      status: 200,
      body: { items: inPeriod, nextCursor: inPeriod.length === 0 ? null : nextCursor },
    };
  });
}

/** The API of an account with these entries on its first page. */
export function apiWithFeed(items: readonly Entry[], nextCursor: string | null = null): FakeApi {
  const api = new FakeApi();
  answerFeed(api, items, nextCursor);
  return api;
}
