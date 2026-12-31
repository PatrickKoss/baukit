import { describe, expect, it } from 'vitest';

import {
  archiveRequestFailure,
  archiveRequestState,
  createActivityArchiveClient,
  initialArchivePeriod,
  isArchiveResultGone,
  nextArchiveCheck,
  planArchivePeriod,
  readArchiveResult,
} from './activity.js';
import { createApiFetch } from './index.js';

const NOW = Date.parse('2026-12-29T12:00:00Z');
const REQUEST = {
  id: 'request-1',
  from: '2026-01-01T00:00:00Z',
  to: '2026-02-01T00:00:00Z',
  createdAt: '2026-12-29T11:00:00Z',
  state: 'queued',
};
const READY = { ...REQUEST, state: 'ready', expiresAt: '2026-12-30T12:00:00Z' };
const ENTRY = {
  id: 'entry-1',
  occurredAt: '2026-01-20T18:04:11Z',
  action: 'item.deleted',
  outcome: 'succeeded',
  actor: { kind: 'self' },
  count: 1,
};
const PERIOD = { from: Date.parse(REQUEST.from), to: Date.parse(REQUEST.to) };

function clientFor(...answers: readonly Response[]) {
  const sent: Request[] = [];
  const fetch = createApiFetch({
    baseUrl: 'https://api.example.test',
    environment: 'test',
    retry: false,
    fetch: (input, init) => {
      sent.push(new Request(input, init));
      const answer = answers[sent.length - 1];
      return answer === undefined
        ? Promise.reject(new Error('no more answers'))
        : Promise.resolve(answer);
    },
  });
  return { client: createActivityArchiveClient(fetch), sent };
}

const refusal = (status: number, code: string, headers: Record<string, string> = {}) =>
  Response.json(
    { error: { code, message: 'Refused.', requestId: 'request-1', details: {} } },
    { status, headers },
  );

describe('activity archive client', () => {
  it('asks for a period and reads the request', async () => {
    const { client, sent } = clientFor(Response.json(REQUEST, { status: 202 }));
    await expect(client.request(PERIOD)).resolves.toEqual(REQUEST);
    expect(sent[0]?.method).toBe('POST');
    expect(sent[0]?.url).toBe('https://api.example.test/me/activity/archive-requests');
    await expect(sent[0]?.json()).resolves.toEqual({
      from: '2026-01-01T00:00:00.000Z',
      to: '2026-02-01T00:00:00.000Z',
    });
  });

  it('keeps the list with a state that this version does not know', async () => {
    const paused = { ...REQUEST, state: 'paused' };
    const { client } = clientFor(Response.json({ items: [paused, READY] }));
    const requests = await client.requests();
    expect(requests.map(archiveRequestState)).toEqual(['other', 'ready']);
  });

  it.each([
    { id: '' },
    { from: 'spring' },
    { createdAt: undefined },
    { state: 1 },
    { expiresAt: 7 },
  ])('refuses a list with %j', async (change) => {
    const { client } = clientFor(Response.json({ items: [{ ...REQUEST, ...change }] }));
    await expect(client.requests()).rejects.toThrow('invalid archive requests response');
  });

  it('passes over the pages of a result that have no entries', async () => {
    const { client, sent } = clientFor(
      Response.json({ items: [], nextCursor: 'a+b' }),
      Response.json({ items: [ENTRY], nextCursor: 'c' }),
      Response.json({ items: [], nextCursor: null }),
    );
    const first = await readArchiveResult(client, 'request/1', undefined);
    expect(first).toEqual({ entries: [ENTRY], next: 'c' });
    await expect(readArchiveResult(client, 'request/1', first.next)).resolves.toEqual({
      entries: [],
      next: undefined,
    });
    const result = 'https://api.example.test/me/activity/archive-requests/request%2F1/result';
    expect(sent.map((request) => request.url)).toEqual([
      result,
      `${result}?cursor=a%2Bb`,
      `${result}?cursor=c`,
    ]);
  });

  it('knows a result that is gone', async () => {
    const { client } = clientFor(refusal(404, 'not_found'), refusal(503, 'unavailable'));
    const gone: unknown = await client.result('a', undefined).catch((error: unknown) => error);
    const down: unknown = await client.result('b', undefined).catch((error: unknown) => error);
    expect([gone, down].map(isArchiveResultGone)).toEqual([true, false]);
  });

  it.each([
    [403, 'recent_sign_in_required', { code: 'sign_in_again' }],
    [403, 'permission_denied', { code: 'not_allowed' }],
    [409, 'activity_request_open', { code: 'already_open' }],
    [429, 'rate_limited', { code: 'too_many_requests' }],
    [400, 'validation_failed', { code: 'unexpected' }],
  ])('sorts the refusal %i %s', async (status, code, expected) => {
    const { client } = clientFor(refusal(status, code));
    const error: unknown = await client.request(PERIOD).catch((reason: unknown) => reason);
    expect(archiveRequestFailure(error)).toEqual(expected);
  });

  it('gives the time from which the account can ask again, and later that the route is held', async () => {
    const days = 9 * 86_400;
    const { client, sent } = clientFor(
      refusal(429, 'activity_request_limit', { 'retry-after': String(days) }),
    );
    const refused: unknown = await client.request(PERIOD).catch((reason: unknown) => reason);
    expect(archiveRequestFailure(refused, NOW)).toEqual({
      code: 'limit',
      retryAt: NOW + days * 1000,
    });
    const held: unknown = await client.request(PERIOD).catch((reason: unknown) => reason);
    expect(archiveRequestFailure(held).code).toBe('later');
    expect(sent).toHaveLength(1);
  });
});

describe('the next look at the list', () => {
  it.each([
    ['nothing changes any more', [{ ...REQUEST, state: 'failed' }], undefined],
    ['a request is queued', [READY, REQUEST], 30_000],
    ['a result expires', [READY], 86_400_000],
    ['the clock of the device is ahead', [{ ...READY, expiresAt: '2026-12-29T11:59:00Z' }], 30_000],
  ])('when %s', (_, requests, expected) => {
    expect(nextArchiveCheck(requests, NOW)).toBe(expected);
  });
});

describe('the period', () => {
  it('starts with the days that only the archive has', () => {
    const form = initialArchivePeriod({}, 'Europe/Berlin', NOW);
    expect(form).toEqual({ from: '2025-11-24', to: '2026-09-28' });
    expect(planArchivePeriod(form, 'Europe/Berlin').status).toBe('ready');
  });

  it('takes the days of an address only when both exist', () => {
    const chosen = { from: '2026-01-01', to: '2026-01-31' };
    expect(initialArchivePeriod(chosen, 'UTC', NOW)).toEqual(chosen);
    expect(initialArchivePeriod({ ...chosen, to: '2026-02-30' }, 'UTC', NOW).to).toBe('2026-09-28');
    expect(initialArchivePeriod({ from: chosen.from }, 'UTC', NOW).from).toBe('2025-11-24');
  });

  it('covers both days in the time zone of the person', () => {
    expect(planArchivePeriod({ from: ' 2026-03-29', to: '2026-03-29 ' }, 'Europe/Berlin')).toEqual({
      status: 'ready',
      period: {
        from: Date.parse('2026-03-28T23:00:00Z'),
        to: Date.parse('2026-03-29T22:00:00Z'),
      },
    });
  });

  it.each([
    ['1.2.2026', '2026-02-28', { field: 'from', code: 'invalid' }],
    ['2026-02-01', '', { field: 'to', code: 'invalid' }],
    ['2026-02-02', '2026-02-01', { field: 'to', code: 'reversed' }],
    ['2025-01-01', '2026-02-05', { field: 'to', code: 'too_long' }],
  ])('refuses %s to %s', (from, to, problem) => {
    expect(planArchivePeriod({ from, to }, 'UTC')).toEqual({ status: 'refused', problem });
  });

  it('allows exactly 400 days', () => {
    expect(planArchivePeriod({ from: '2025-01-01', to: '2026-02-04' }, 'UTC').status).toBe('ready');
  });
});
