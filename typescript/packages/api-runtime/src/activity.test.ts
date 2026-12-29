import { describe, expect, it } from 'vitest';

import {
  activityFailure,
  activityParts,
  firstActivityPosition,
  groupActivityByDay,
  readActivity,
  type ActivityEntry,
  type ActivityPage,
  type ActivityPeriod,
  type ActivityPosition,
  type ActivityQuery,
} from './activity.js';
import { NetworkError } from './index.js';

const DAY_MS = 86_400_000;
const NOW = Date.parse('2026-12-25T12:00:00Z');
const BERLIN = 'Europe/Berlin';
const SEARCH = { period: 'all', actions: ['item.deleted'], doneBy: { kind: 'session' } } as const;

const entry = (occurredAt: string, change: Partial<ActivityEntry> = {}): ActivityEntry => ({
  id: occurredAt,
  occurredAt,
  action: 'item.deleted',
  outcome: 'succeeded',
  actor: { kind: 'self' },
  count: 1,
  ...change,
});
const OLD = entry('2026-01-10T10:00:00Z');

function clientWith(...answers: readonly (ActivityPage | Error)[]) {
  const queries: ActivityQuery[] = [];
  const page = (query: ActivityQuery): Promise<ActivityPage> => {
    const answer = answers[queries.length] ?? { items: [], nextCursor: null };
    queries.push(query);
    return answer instanceof Error ? Promise.reject(answer) : Promise.resolve(answer);
  };
  return { client: { page }, queries };
}
const EMPTY = { items: [], nextCursor: null };

const range = (period: ActivityPeriod, timeZone: string, now: number) => {
  const { from, to } = firstActivityPosition({ period }, timeZone, now);
  return [new Date(from).toISOString(), new Date(to).toISOString()];
};

describe('activity period', () => {
  it('covers whole local days up to the end of today', () => {
    expect(range(7, BERLIN, NOW)).toEqual(['2026-12-18T23:00:00.000Z', '2026-12-25T23:00:00.000Z']);
    expect(range(7, 'America/New_York', Date.parse('2026-12-25T02:00:00Z'))).toEqual([
      '2026-12-18T05:00:00.000Z',
      '2026-12-25T05:00:00.000Z',
    ]);
  });

  it('follows the change to winter time', () => {
    expect(range(7, BERLIN, Date.parse('2026-10-27T12:00:00Z'))).toEqual([
      '2026-10-20T22:00:00.000Z',
      '2026-10-27T23:00:00.000Z',
    ]);
  });

  it('starts everything 400 days ago', () => {
    expect(range('all', 'UTC', NOW)).toEqual([
      '2025-11-20T00:00:00.000Z',
      '2026-12-26T00:00:00.000Z',
    ]);
  });
});

describe('reading the activity', () => {
  const start = firstActivityPosition(SEARCH, 'UTC', NOW);

  it('returns a page and goes on with its cursor and the same period', async () => {
    const { client, queries } = clientWith(
      { items: [entry('2026-12-25T10:00:00Z')], nextCursor: 'second' },
      { items: [entry('2026-12-24T10:00:00Z')], nextCursor: null },
    );
    const first = await readActivity(client, SEARCH, start);
    expect(first.next).toEqual({ ...start, cursor: 'second' });
    await readActivity(client, SEARCH, first.next ?? start);
    const [one, two] = queries;
    expect(one).toMatchObject({ actions: SEARCH.actions, doneBy: SEARCH.doneBy, to: start.to });
    expect(two).toEqual({ ...one, cursor: 'second' });
  });

  it('passes empty parts until it finds an entry', async () => {
    const { client, queries } = clientWith(EMPTY, EMPTY, { items: [OLD], nextCursor: null });
    const part = await readActivity(client, SEARCH, start);
    expect(part.entries).toEqual([OLD]);
    expect(part.next).toMatchObject({ from: start.from, to: queries[2]?.from });
  });

  it('covers the whole period without a gap, in parts of at most 92 days', async () => {
    const { client, queries } = clientWith();
    await expect(readActivity(client, SEARCH, start)).resolves.toEqual({
      entries: [],
      next: undefined,
    });
    expect(queries).toHaveLength(5);
    expect(queries.map(({ to }) => to)).toEqual([
      start.to,
      ...queries.slice(0, -1).map(({ from }) => from),
    ]);
    expect(queries.at(-1)?.from).toBe(start.from);
    expect(Math.max(...queries.map(({ from, to }) => to - from))).toBe(92 * DAY_MS);
  });

  it('asks once for 90 days', async () => {
    const { client, queries } = clientWith();
    const position = firstActivityPosition({ period: 90 }, BERLIN, NOW);
    await readActivity(client, { ...SEARCH, period: 90 }, position);
    expect(queries).toHaveLength(1);
  });

  it('can read the same position again after a failure', async () => {
    const lost = new NetworkError('offline', 'request-1', null);
    const { client, queries } = clientWith(EMPTY, lost, EMPTY, { items: [OLD], nextCursor: null });
    const error: unknown = await readActivity(client, SEARCH, start).catch(
      (reason: unknown) => reason,
    );
    expect(activityFailure(error)).toEqual({ code: 'no_answer' });
    const part = await readActivity(client, SEARCH, start);
    expect(part.entries).toEqual([OLD]);
    expect(queries[2]).toEqual(queries[0]);
  });

  it('hands the signal to every request', async () => {
    const { signal } = new AbortController();
    const signals: unknown[] = [];
    const page = (_: ActivityQuery, init?: { readonly signal?: unknown }) => {
      signals.push(init?.signal);
      return Promise.resolve(EMPTY);
    };
    const position: ActivityPosition = { ...start, from: start.to - 100 * DAY_MS };
    await readActivity({ page }, SEARCH, position, { signal });
    expect(signals).toEqual([signal, signal]);
  });
});

describe('days', () => {
  it('puts entries under their local day', () => {
    const entries = [
      entry('2026-12-25T10:00:00Z'),
      entry('2026-12-24T23:00:00Z'),
      entry('2026-12-24T22:59:59Z'),
      entry('2026-12-20T10:00:00Z'),
    ];
    const dates = (timeZone: string) =>
      groupActivityByDay(entries, timeZone).map((day) => [day.date, day.entries.length]);
    expect(dates(BERLIN)).toEqual([
      ['2026-12-25', 2],
      ['2026-12-24', 1],
      ['2026-12-20', 1],
    ]);
    expect(dates('UTC')).toEqual([
      ['2026-12-25', 1],
      ['2026-12-24', 2],
      ['2026-12-20', 1],
    ]);
    expect(groupActivityByDay([], BERLIN)).toEqual([]);
  });
});

describe('parts of a sentence', () => {
  const doer = (change: Partial<ActivityEntry>) =>
    activityParts(entry('2026-12-25T10:00:00Z', change)).doer;

  it.each([
    [{ kind: 'session' }, { kind: 'me' }],
    [{ kind: 'telepathy' }, { kind: 'me_other_way' }],
    [{ kind: 'system' }, { kind: 'system' }],
    [
      { kind: 'api_token', id: '1', label: 'laptop', active: false },
      { kind: 'my_token', name: 'laptop' },
    ],
    [
      { kind: 'api_token', id: '1' },
      { kind: 'my_token', name: undefined },
    ],
    [
      { kind: 'oauth_client', id: '1', label: 'https://assistant.example/client.json' },
      { kind: 'my_agent', name: 'assistant.example' },
    ],
    [
      { kind: 'oauth_client', id: '1', label: ' ' },
      { kind: 'my_agent', name: undefined },
    ],
  ])('reads the own credential %j', (via, expected) => {
    expect(doer({ via })).toEqual(expected);
  });

  it.each([
    [
      { kind: 'member', label: 'Robin' },
      { kind: 'member', name: 'Robin' },
    ],
    [{ kind: 'former_member' }, { kind: 'former_member' }],
    [{ kind: 'support', label: 'Robin' }, { kind: 'support' }],
    [{ kind: 'system' }, { kind: 'system' }],
    [{ kind: 'robot' }, { kind: 'other' }],
  ])('reads the actor %j', (actor, expected) => {
    expect(doer({ actor })).toEqual(expected);
  });

  it('takes the person when no credential is named', () => {
    expect(doer({})).toEqual({ kind: 'me' });
  });

  it('keeps what happened, to what and how often', () => {
    const target = { kind: 'item', id: '1', label: 'Shopping' };
    expect(
      activityParts(entry('2026-12-25T10:00:00Z', { target, count: 3, outcome: 'denied' })),
    ).toEqual({
      doer: { kind: 'me' },
      action: 'item.deleted',
      target: 'Shopping',
      count: 3,
      denied: true,
      answer: undefined,
      occurredAt: '2026-12-25T10:00:00Z',
    });
  });

  it.each([
    ['approved', 'approved'],
    ['rejected', 'rejected'],
    ['postponed', undefined],
  ])('names the answer %s of the person as %s', (answer, expected) => {
    const decision = { answer, pendingActionId: 'action-1' };
    expect(activityParts(entry('2026-12-25T10:00:00Z', { decision })).answer).toBe(expected);
  });
});
