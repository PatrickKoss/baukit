import { describe, expect, it } from 'vitest';

import { activityFailure, createActivityClient, type ActivityQuery } from './activity.js';
import { createApiFetch } from './index.js';

const ENTRY = {
  id: 'entry-1',
  occurredAt: '2026-12-20T18:04:11.123456Z',
  action: 'item.deleted',
  outcome: 'succeeded',
  actor: { kind: 'self' },
  via: { kind: 'api_token', id: 'token-1', label: 'laptop', active: true },
  target: { kind: 'item' },
  count: 3,
};
const PERIOD = {
  from: Date.parse('2026-12-01T00:00:00Z'),
  to: Date.parse('2026-12-26T00:00:00Z'),
};

function clientFor(status: number, body: unknown) {
  const sent: URL[] = [];
  const fetch = createApiFetch({
    baseUrl: 'https://api.example.test',
    environment: 'test',
    retry: false,
    fetch: (input, init) => {
      sent.push(new URL(new Request(input, init).url));
      return Promise.resolve(Response.json(body, { status }));
    },
  });
  return { client: createActivityClient(fetch), sent };
}

async function sentFor(query: Partial<ActivityQuery>): Promise<string[]> {
  const { client, sent } = clientFor(200, { items: [], nextCursor: null });
  await client.page({ ...PERIOD, ...query });
  return sent.flatMap((url) => [
    url.pathname,
    ...[...url.searchParams].map((one) => one.join('=')),
  ]);
}

const answer = (change: Record<string, unknown>) =>
  clientFor(200, { items: [{ ...ENTRY, ...change }], nextCursor: null }).client.page(PERIOD);

describe('activity client', () => {
  it('sends the period and only the filters that are set', async () => {
    const period = ['from=2026-12-01T00:00:00.000Z', 'to=2026-12-26T00:00:00.000Z'];
    await expect(sentFor({})).resolves.toEqual(['/me/activity', ...period]);
    await expect(
      sentFor({ actions: ['item.deleted', 'item.updated'], cursor: 'a+b/c=&' }),
    ).resolves.toEqual([
      '/me/activity',
      ...period,
      'action=item.deleted',
      'action=item.updated',
      'cursor=a+b/c=&',
    ]);
    await expect(sentFor({ doneBy: { kind: 'session' } })).resolves.toContain('via=session');
    await expect(sentFor({ doneBy: { kind: 'credential', id: 'token-1' } })).resolves.toContain(
      'viaId=token-1',
    );
  });

  it('reads an entry with every field and one with only the required fields', async () => {
    const page = { items: [ENTRY], nextCursor: 'next' };
    await expect(clientFor(200, page).client.page(PERIOD)).resolves.toEqual(page);
    await expect(answer({ via: undefined, target: undefined })).resolves.toBeDefined();
  });

  it('reads actions, actors and credentials that it does not know', async () => {
    const change = { action: 'moon.landed', actor: { kind: 'robot' }, via: { kind: 'telepathy' } };
    await expect(answer(change)).resolves.toMatchObject({ items: [change] });
  });

  it.each([
    { id: '' },
    { occurredAt: 'yesterday' },
    { action: 7 },
    { outcome: undefined },
    { actor: {} },
    { via: { kind: 'api_token', active: 'yes' } },
    { target: { kind: 'item', label: null } },
    { decision: { answer: 'approved' } },
    { count: 0 },
    { count: 1.5 },
  ])('refuses an entry with %j', async (change) => {
    await expect(answer(change)).rejects.toThrow('invalid activity response');
  });

  it.each([[], { items: [] }, { items: {}, nextCursor: null }, { items: [], nextCursor: '' }])(
    'refuses the page %j',
    async (body) => {
      await expect(clientFor(200, body).client.page(PERIOD)).rejects.toThrow(TypeError);
    },
  );

  it.each([
    [400, 'validation_failed', 'unexpected'],
    [401, 'unauthenticated', 'signed_out'],
    [403, 'permission_denied', 'not_allowed'],
    [429, 'rate_limited', 'too_many_requests'],
    [503, 'unavailable', 'unavailable'],
    [504, 'gateway_timeout', 'no_answer'],
  ])('sorts the refusal %i as %s', async (status, code, expected) => {
    const body = { error: { code, message: 'Refused.', requestId: 'request-1', details: {} } };
    const error: unknown = await clientFor(status, body)
      .client.page(PERIOD)
      .catch((reason: unknown) => reason);
    expect(activityFailure(error).code).toBe(expected);
  });
});
