import { inspect } from 'node:util';

import { describe, expect, it } from 'vitest';

import { ApiError, createApiFetch, isApiError, MockFetch } from './index.js';
import { createPermissionsClient, permissionFailure } from './permissions.js';

const TOKEN = {
  id: 'token-1',
  name: 'Backup',
  displayPrefix: 'bk_abc12345',
  permissions: ['items:read', 'reports:read'],
  createdAt: '2026-12-01T10:00:00Z',
  expiresAt: '2027-03-01T10:00:00.123456Z',
  active: true,
};
const GRANT = {
  id: 'grant-1',
  clientId: 'https://assistant.example/client.json',
  permissions: ['items:read'],
  createdAt: '2026-12-01T10:00:00Z',
  expiresAt: '2027-03-01T10:00:00Z',
  active: true,
};
const PERMISSIONS = {
  version: 1,
  permissions: [{ scope: 'items:read', action: 'read', onByDefault: true }],
};

interface Sent {
  readonly method: string;
  readonly path: string;
  readonly body: string;
}

function clientFor(status: number, body?: unknown) {
  const sent: Sent[] = [];
  const fetch = createApiFetch({
    baseUrl: 'https://api.example.test',
    environment: 'test',
    fetch: async (input, init) => {
      const request = new Request(input, init);
      const { pathname } = new URL(request.url);
      sent.push({ method: request.method, path: pathname, body: await request.text() });
      return body === undefined ? new Response(null, { status }) : Response.json(body, { status });
    },
  });
  return { client: createPermissionsClient(fetch), sent };
}

const refusal = (code: string) => ({
  error: { code, message: 'Refused.', requestId: 'request-1', details: {} },
});

describe('permissions client while network failures hold the origin', () => {
  it('sends each change and holds back the lists', async () => {
    const network = new MockFetch().enqueue(new TypeError('offline'));
    const client = createPermissionsClient(
      createApiFetch({
        baseUrl: 'https://api.example.test',
        environment: 'test',
        fetch: network.fetch,
        retry: false,
        cooldown: { networkFailureThreshold: 1, networkFailureCooldownMs: 30_000, random: () => 0 },
        now: () => 0,
      }),
    );
    await expect(client.permissions()).rejects.toThrow();
    const change = { label: null, permissions: ['items:read'], expiresAt: GRANT.expiresAt };
    const changes = [
      () =>
        client.createApiToken({ name: 'Backup', permissions: ['items:read'], expiresInDays: 90 }),
      () => client.revokeApiToken('token-1'),
      () => client.changeAgentGrant('grant-1', change),
      () => client.revokeAgentGrant('grant-1'),
      () => client.reconnectAgentGrant('grant-1'),
    ];
    for (const [index, send] of changes.entries()) {
      network.enqueue(new TypeError('offline'));
      await expect(send()).rejects.toThrow();
      expect(network.requests).toHaveLength(index + 2);
    }
    await expect(client.apiTokens()).rejects.toThrow();
    expect(network.requests).toHaveLength(changes.length + 1);
  });
});

describe('permissions client', () => {
  it('reads permissions, tokens and grants', async () => {
    const { permissions } = PERMISSIONS;
    await expect(clientFor(200, PERMISSIONS).client.permissions()).resolves.toEqual(permissions);
    await expect(clientFor(200, [TOKEN]).client.apiTokens()).resolves.toEqual([TOKEN]);
    await expect(clientFor(200, [GRANT]).client.agentGrants()).resolves.toEqual([GRANT]);
  });

  it('sends each change to its route', async () => {
    const created = clientFor(201, { ...TOKEN, token: 'bk_secret' });
    const token = { name: 'Backup', permissions: ['items:read'], expiresInDays: 90 };
    await expect(created.client.createApiToken(token)).resolves.toMatchObject({
      token: 'bk_secret',
    });
    expect(created.sent).toEqual([
      { method: 'POST', path: '/api-tokens', body: JSON.stringify(token) },
    ]);

    const changed = clientFor(200, GRANT);
    const change = { label: null, permissions: [], expiresAt: GRANT.expiresAt };
    await changed.client.changeAgentGrant('grant-1', change);
    await changed.client.reconnectAgentGrant('a/b');
    expect(changed.sent).toEqual([
      { method: 'PATCH', path: '/agent-grants/grant-1', body: JSON.stringify(change) },
      { method: 'POST', path: '/agent-grants/a%2Fb/reconnect', body: '' },
    ]);

    const revoked = clientFor(204);
    await revoked.client.revokeApiToken('token-1');
    await revoked.client.revokeAgentGrant('grant-1');
    expect(revoked.sent.map(({ method, path }) => `${method} ${path}`)).toEqual([
      'DELETE /api-tokens/token-1',
      'DELETE /agent-grants/grant-1',
    ]);
  });

  it.each([
    ['the old limit', {}],
    ['no limit', { writeLimitPerDay: null, spendLimitPerDay: null }],
    ['a new limit', { writeLimitPerDay: 20, spendLimitPerDay: 50 }],
  ])('changes a grant to %s', async (_name, limit) => {
    const { client, sent } = clientFor(200, GRANT);
    const change = { label: null, permissions: [], expiresAt: GRANT.expiresAt, ...limit };
    await client.changeAgentGrant('grant-1', change);
    expect(sent[0]?.body).toBe(JSON.stringify(change));
  });

  it('counts a token or grant that is already gone as revoked', async () => {
    const tokens = clientFor(404, refusal('api_token_not_found')).client;
    await expect(tokens.revokeApiToken('token-1')).resolves.toBeUndefined();
    const grants = clientFor(404, refusal('agent_grant_not_found')).client;
    await expect(grants.revokeAgentGrant('grant-1')).resolves.toBeUndefined();
  });

  it('rejects when a revocation was refused for another reason', async () => {
    const { client } = clientFor(403, refusal('permission_denied'));
    await expect(client.revokeApiToken('token-1')).rejects.toBeInstanceOf(ApiError);
    await expect(client.revokeAgentGrant('grant-1')).rejects.toSatisfy((error) =>
      isApiError(error, 'permission_denied'),
    );
  });

  it.each([
    ['an unknown action', { permissions: [{ ...PERMISSIONS.permissions[0], action: 'admin' }] }],
    ['no list', { version: 1 }],
  ])('refuses permissions with %s', async (_name, body) => {
    await expect(clientFor(200, body).client.permissions()).rejects.toThrow(TypeError);
  });

  it.each([
    ['no expiry', { expiresAt: undefined }],
    ['an expiry that is no time', { expiresAt: 'soon' }],
    ['a revocation that is no time', { revokedAt: null }],
    ['a daily limit of nothing', { writeLimitPerDay: 0 }],
    ['a daily spending limit of nothing', { spendLimitPerDay: 0 }],
    ['permissions that are no texts', { permissions: [1] }],
  ])('refuses a token and a grant with %s', async (_name, change) => {
    const tokens = clientFor(200, [{ ...TOKEN, ...change }]).client;
    await expect(tokens.apiTokens()).rejects.toThrow(TypeError);
    const grants = clientFor(200, [{ ...GRANT, ...change }]).client;
    await expect(grants.agentGrants()).rejects.toThrow(TypeError);
  });

  it.each([
    ['without its secret', JSON.stringify(TOKEN)],
    ['with a broken field', JSON.stringify({ ...TOKEN, active: 'yes', token: 'bk_secret' })],
    ['cut off', '{"token":"bk_secret'],
    ['that is no JSON', 'bk_secret'],
  ])('refuses a created token %s, and keeps the secret out of the error', async (_name, body) => {
    const client = createPermissionsClient(() => Promise.resolve(new Response(body)));
    const error: unknown = await client
      .createApiToken({ name: 'Backup', permissions: ['items:read'], expiresInDays: 90 })
      .catch((reason: unknown) => reason);
    expect(permissionFailure(error)).toEqual({ code: 'no_answer' });
    expect(inspect(error)).not.toContain('bk_secret');
  });

  it('reports a change whose answer breaks off as one that may have worked', async () => {
    const client = createPermissionsClient(() => {
      const body = new ReadableStream({
        start: (controller) => {
          controller.error(new TypeError('terminated'));
        },
      });
      return Promise.resolve(new Response(body));
    });
    const change = { label: null, permissions: ['items:read'], expiresAt: GRANT.expiresAt };
    for (const answer of [
      client.changeAgentGrant('grant-1', change),
      client.reconnectAgentGrant('grant-1'),
    ]) {
      const error: unknown = await answer.catch((reason: unknown) => reason);
      expect(permissionFailure(error)).toEqual({ code: 'no_answer' });
    }
  });
});
