import { describe, expect, it } from 'vitest';

import { ApiError, createApiFetch, MockFetch } from './index.js';
import {
  askedBy,
  createPendingActionsClient,
  pendingActionFailure,
  pendingActionState,
  shownPendingActions,
  type PendingAction,
} from './pending-actions.js';

const NOW = Date.parse('2026-12-20T12:00:00Z');
const ACTION: PendingAction = {
  id: 'action-1',
  kind: 'item.delete',
  permissions: ['items:delete'],
  via: 'oauth_client',
  viaId: 'grant-1',
  state: 'pending',
  createdAt: '2026-12-20T10:00:00Z',
  expiresAt: '2026-12-21T10:00:00.123456Z',
  target: { id: 'item-1', name: 'Book' },
};
const CREDENTIAL = {
  permissions: [],
  createdAt: ACTION.createdAt,
  expiresAt: ACTION.expiresAt,
  active: true,
};

function clientFor(status: number, body: unknown) {
  const sent: string[] = [];
  const fetch = createApiFetch({
    baseUrl: 'https://api.example.test',
    environment: 'test',
    retry: false,
    fetch: (input, init) => {
      const request = new Request(input, init);
      sent.push(`${request.method} ${new URL(request.url).pathname}`);
      return Promise.resolve(Response.json(body, { status }));
    },
  });
  return { client: createPendingActionsClient(fetch), sent };
}

const refusal = (code: string, details: Readonly<Record<string, string>> = {}) => ({
  error: { code, message: 'Refused.', requestId: 'request-1', details },
});

const failureOf = (answer: Promise<unknown>): Promise<unknown> =>
  answer.then(() => 'no failure', pendingActionFailure);

describe('pending actions client', () => {
  it('reads the list', async () => {
    const done = {
      ...ACTION,
      state: 'done',
      target: undefined,
      decidedAt: ACTION.createdAt,
      refusedSend: { at: ACTION.createdAt, code: 'revoked' },
    };
    const body = [ACTION, { ...ACTION, target: { id: 'item-1' }, outdated: true }, done];
    await expect(clientFor(200, body).client.list()).resolves.toEqual(
      JSON.parse(JSON.stringify(body)),
    );
  });

  it('sends each answer to its route', async () => {
    const { client, sent } = clientFor(200, { ...ACTION, state: 'done' });
    await client.approve('action-1');
    await client.reject('a/b');
    expect(sent).toEqual([
      'POST /pending-actions/action-1/approve',
      'POST /pending-actions/a%2Fb/reject',
    ]);
  });

  it.each([
    ['an unknown state', { state: 'paused' }],
    ['an expiry that is no time', { expiresAt: 'soon' }],
    ['a target without an ID', { target: { name: 'Book' } }],
    ['a mark for a changed object that is no boolean', { outdated: 'yes' }],
    ['a refused send without a code', { refusedSend: { at: ACTION.createdAt } }],
  ])('refuses an action with %s', async (_name, change) => {
    const { client } = clientFor(200, [{ ...ACTION, ...change }]);
    await expect(client.list()).rejects.toThrow(TypeError);
  });

  it('sends an answer while network failures hold the origin', async () => {
    const network = new MockFetch().enqueue(new TypeError('offline'));
    const client = createPendingActionsClient(
      createApiFetch({
        baseUrl: 'https://api.example.test',
        environment: 'test',
        fetch: network.fetch,
        retry: false,
        cooldown: { networkFailureThreshold: 1, networkFailureCooldownMs: 30_000, random: () => 0 },
        now: () => 0,
      }),
    );
    await expect(client.list()).rejects.toThrow();
    network.enqueue(new TypeError('offline')).enqueue(new TypeError('offline'));
    await expect(client.approve('action-1')).rejects.toThrow();
    await expect(client.reject('action-1')).rejects.toThrow();
    expect(network.requests).toHaveLength(3);
    await expect(client.list()).rejects.toThrow();
    expect(network.requests).toHaveLength(3);
  });
});

describe('failure of an answer', () => {
  it.each([
    [409, refusal('action_decided', { state: 'done' }), { code: 'already_approved' }],
    [409, refusal('action_decided', { state: 'rejected' }), { code: 'already_rejected' }],
    [409, refusal('action_decided', { state: 'cancelled' }), { code: 'no_longer_waits' }],
    [404, refusal('not_found'), { code: 'no_longer_waits' }],
    [409, refusal('action_outdated'), { code: 'action_outdated' }],
    [
      429,
      refusal('grant_limit_reached', { resetsAt: '2026-12-21T00:00:00Z' }),
      { code: 'daily_limit_reached', resetAt: Date.parse('2026-12-21T00:00:00Z') },
    ],
    [403, refusal('permission_denied'), { code: 'not_allowed' }],
    [200, { id: 'cut off' }, { code: 'no_answer' }],
  ])('sorts the answer %i %j', async (status, body, failure) => {
    await expect(failureOf(clientFor(status, body).client.approve('action-1'))).resolves.toEqual(
      failure,
    );
  });

  it('keeps a failure that is not about the action', () => {
    expect(pendingActionFailure(new ApiError(refusal('rate_limited'), 429))).toEqual({
      code: 'too_many_requests',
    });
    expect(pendingActionFailure(new Error('unknown'))).toEqual({ code: 'unexpected' });
  });
});

describe('list of pending actions', () => {
  it('counts a waiting action as cancelled once its time is over', () => {
    const end = Date.parse(ACTION.expiresAt);
    expect(pendingActionState(ACTION, end - 1)).toBe('pending');
    expect(pendingActionState(ACTION, end)).toBe('cancelled');
    expect(pendingActionState({ ...ACTION, state: 'done' }, end)).toBe('done');
  });

  it('shows every waiting action and the five that ended last', () => {
    const waiting = Array.from({ length: 7 }, (_, index) => ({
      ...ACTION,
      id: `waiting-${String(index)}`,
    }));
    const ended = Array.from({ length: 7 }, (_, index) => ({
      ...ACTION,
      id: `ended-${String(index)}`,
      state: 'rejected' as const,
      decidedAt: `2026-12-1${String(index)}T10:00:00Z`,
    }));
    expect(shownPendingActions([...waiting, ...ended], NOW).map(({ id }) => id)).toEqual([
      ...waiting.map(({ id }) => id),
      ...[6, 5, 4, 3, 2].map((index) => `ended-${String(index)}`),
    ]);
  });

  it('names the token or agent that asked', () => {
    const tokens = [{ ...CREDENTIAL, id: 'token-1', name: 'Backup', displayPrefix: 'bk_a' }];
    const agents = [{ ...CREDENTIAL, id: 'grant-1', clientId: 'https://helper.example/client' }];
    expect(askedBy(ACTION, tokens, agents)).toBe('helper.example');
    expect(askedBy({ via: 'api_token', viaId: 'token-1' }, tokens, agents)).toBe('Backup');
    expect(askedBy({ via: 'api_token', viaId: 'grant-1' }, tokens, agents)).toBeUndefined();
    expect(askedBy({ via: 'oauth_client' }, tokens, agents)).toBeUndefined();
  });
});
