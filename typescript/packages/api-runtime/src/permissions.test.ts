import { describe, expect, it } from 'vitest';

import { accountChangedError } from './account.js';
import { ApiError, ApiUnavailableError, HttpError, NetworkError } from './index.js';
import {
  addedRisks,
  agentName,
  credentialState,
  grantChange,
  grantForm,
  groupPermissions,
  invalidGrantFields,
  invalidTokenFields,
  isGrantChanged,
  newTokenForm,
  permissionFailure,
  withPermission,
  type AgentGrant,
  type Permission,
  type PermissionAction,
} from './permissions.js';

const permission = (scope: string, action: PermissionAction, onByDefault = false): Permission => ({
  scope,
  action,
  onByDefault,
});

const KNOWN = [
  permission('items:delete', 'delete'),
  permission('items:read', 'read', true),
  permission('items:write', 'write', true),
  permission('mail:send', 'send'),
  permission('notes:read', 'read'),
  permission('orders:spend', 'spend', true),
  permission('pages:fetch', 'fetch'),
  permission('tags:write', 'write'),
];
const NOW = Date.parse('2026-12-25T12:00:00Z');
const DAY_MS = 86_400_000;
const GRANT: AgentGrant = {
  id: 'grant-1',
  clientId: 'assistant',
  label: 'Laptop',
  permissions: ['items:read', 'old:read'],
  createdAt: '2026-12-01T10:00:00Z',
  expiresAt: '2027-03-01T10:00:00.123456Z',
  active: true,
};
const inDays = (days: number): string => new Date(NOW + days * DAY_MS).toISOString();

describe('groups of permissions', () => {
  it('follow the order of the actions and leave out empty ones', () => {
    expect(groupPermissions(KNOWN)).toEqual([
      { action: 'read', scopes: ['items:read', 'notes:read'] },
      { action: 'write', scopes: ['items:write', 'tags:write'] },
      { action: 'delete', scopes: ['items:delete'] },
      { action: 'send', scopes: ['mail:send'] },
      { action: 'spend', scopes: ['orders:spend'] },
      { action: 'fetch', scopes: ['pages:fetch'] },
    ]);
  });

  it('show a held scope that the list does not know', () => {
    expect(groupPermissions([permission('items:read', 'read')], GRANT.permissions)).toEqual([
      { action: 'read', scopes: ['items:read'] },
      { action: 'unknown', scopes: ['old:read'] },
    ]);
  });
});

describe('a selection', () => {
  it('gets read together with write, where the resource has it', () => {
    expect(withPermission(KNOWN, [], 'items:write', true)).toEqual(['items:write', 'items:read']);
    expect(withPermission(KNOWN, ['items:read'], 'items:write', true)).toEqual([
      'items:read',
      'items:write',
    ]);
    expect(withPermission(KNOWN, [], 'tags:write', true)).toEqual(['tags:write']);
    expect(withPermission(KNOWN, [], 'items:delete', true)).toEqual(['items:delete']);
  });

  it('loses only the unchecked scope, also an unknown one', () => {
    expect(withPermission(KNOWN, ['items:read', 'old:read'], 'old:read', false)).toEqual([
      'items:read',
    ]);
  });

  it('names what it adds that deletes, sends, spends or fetches', () => {
    const all = KNOWN.map(({ scope }) => scope);
    expect(addedRisks(KNOWN, [], all)).toEqual([
      'items:delete',
      'mail:send',
      'orders:spend',
      'pages:fetch',
    ]);
    expect(addedRisks(KNOWN, ['items:delete', 'mail:send'], ['items:delete'])).toEqual([]);
  });
});

describe('a new token', () => {
  it('starts with the read permissions that are on by default and 90 days', () => {
    expect(newTokenForm(KNOWN)).toEqual({
      name: '',
      permissions: ['items:read'],
      objects: {},
      askFirst: {},
      writeLimitPerDay: '',
      spendLimitPerDay: '',
      expiresInDays: 90,
    });
  });

  it('names the fields that the server would refuse', () => {
    const form = { ...newTokenForm(KNOWN), name: 'Backup', expiresInDays: 365 };
    expect(invalidTokenFields(KNOWN, form)).toEqual([]);
    const wrong = {
      name: ' ',
      permissions: [],
      objects: {},
      askFirst: {},
      writeLimitPerDay: '0',
      spendLimitPerDay: 'x',
    };
    expect(invalidTokenFields(KNOWN, { ...wrong, expiresInDays: 0 })).toEqual([
      'name',
      'permissions',
      'writeLimitPerDay',
      'spendLimitPerDay',
      'expiresInDays',
    ]);
    expect(invalidTokenFields(KNOWN, { ...form, name: '🔑'.repeat(100) })).toEqual([]);
    expect(invalidTokenFields(KNOWN, { ...form, name: '🔑'.repeat(101) })).toEqual(['name']);
    expect(invalidTokenFields(KNOWN, { ...form, expiresInDays: 366 })).toEqual(['expiresInDays']);
    expect(invalidTokenFields(KNOWN, { ...form, expiresInDays: 1.5 })).toEqual(['expiresInDays']);
  });
});

describe('a changed grant', () => {
  it('sends back what the person did not change', () => {
    const form = grantForm(GRANT);
    expect(isGrantChanged(KNOWN, GRANT, form)).toBe(false);
    expect(grantChange(KNOWN, GRANT, { ...form, label: ' Phone ' }, NOW)).toEqual({
      label: 'Phone',
      permissions: ['items:read', 'old:read'],
      expiresAt: '2027-03-01T10:00:00.123456Z',
    });
  });

  it('is not changed by a scope that was unchecked and checked again', () => {
    const permissions = ['old:read', 'items:read'];
    expect(isGrantChanged(KNOWN, GRANT, { ...grantForm(GRANT), permissions })).toBe(false);
  });

  it.each([
    ['label', { label: '' }, { label: null }],
    ['permissions', { permissions: [] }, { permissions: [] }],
    ['expiry', { expiresInDays: 30 }, { expiresAt: inDays(30) }],
  ])('sends a new %s', (_name, change, expected) => {
    const form = { ...grantForm(GRANT), ...change };
    expect(isGrantChanged(KNOWN, GRANT, form)).toBe(true);
    expect(grantChange(KNOWN, GRANT, form, NOW)).toMatchObject(expected);
  });

  it('keeps the longest expiry valid for a server clock that is a minute behind', () => {
    const { expiresAt } = grantChange(
      KNOWN,
      GRANT,
      { ...grantForm(GRANT), expiresInDays: 365 },
      NOW,
    );
    const left = Date.parse(expiresAt) - (NOW - 60_000);
    expect(left).toBeLessThanOrEqual(365 * DAY_MS);
    expect(left).toBeGreaterThan(364 * DAY_MS);
  });

  it('may have no permission, but no label over 100 characters and no expiry over 365 days', () => {
    const form = grantForm(GRANT);
    expect(invalidGrantFields(KNOWN, { ...form, permissions: [] })).toEqual([]);
    expect(
      invalidGrantFields(KNOWN, { ...form, label: 'a'.repeat(101), expiresInDays: 366 }),
    ).toEqual(['label', 'expiresAt']);
  });
});

describe('a token or grant', () => {
  it.each([
    ['active', { expiresAt: inDays(8) }],
    ['expires_soon', { expiresAt: inDays(7) }],
    ['expired', { expiresAt: inDays(0) }],
    ['expired', { expiresAt: inDays(30), active: false }],
    ['revoked', { expiresAt: inDays(-1), active: false, revokedAt: inDays(-2) }],
  ])('is %s', (state, credential) => {
    expect(credentialState({ active: true, ...credential }, NOW)).toBe(state);
  });

  it('has a name for a person', () => {
    expect(agentName(GRANT)).toBe('Laptop');
    expect(agentName({ clientId: 'https://assistant.example/oauth/client.json' })).toBe(
      'assistant.example',
    );
    expect(agentName({ clientId: 'desktop-client', label: ' ' })).toBe('desktop-client');
  });
});

describe('a failure', () => {
  const refused = (status: number, code: string, details = {}) =>
    new ApiError({ error: { code, message: 'Refused.', requestId: 'request-1', details } }, status);

  it.each([
    [
      refused(400, 'validation_failed', { name: ['is required'], other: ['x'] }),
      { code: 'invalid_fields', fields: ['name'] },
    ],
    [
      refused(400, 'unknown_permission', { permissions: ['old:read'] }),
      { code: 'unknown_permission', permissions: ['old:read'] },
    ],
    [
      refused(409, 'api_token_limit_reached', { limit: 20 }),
      { code: 'token_limit_reached', limit: 20 },
    ],
    [
      refused(429, 'grant_limit_reached', { limit: 20, resetsAt: '2026-12-26T00:00:00Z' }),
      { code: 'daily_limit_reached', resetAt: Date.parse('2026-12-26T00:00:00Z') },
    ],
    [refused(409, 'operation_id_reused'), { code: 'operation_id_reused' }],
    [refused(404, 'agent_grant_not_found'), { code: 'not_found' }],
    [refused(404, 'api_token_not_found'), { code: 'not_found' }],
    [refused(401, 'unauthorized'), { code: 'signed_out' }],
    [refused(403, 'permission_denied'), { code: 'not_allowed' }],
    [refused(429, 'rate_limited'), { code: 'too_many_requests' }],
    [refused(503, 'service_unavailable'), { code: 'unavailable', retryAt: undefined }],
    [refused(500, 'internal_error'), { code: 'unexpected' }],
    [
      new HttpError(new Response(null, { status: 503 }), ''),
      { code: 'unavailable', retryAt: undefined },
    ],
    [
      new HttpError(new Response(null, { status: 503 }), '', 5_000, NOW + 5_000),
      { code: 'unavailable', retryAt: NOW + 5_000 },
    ],
    [new HttpError(new Response(null, { status: 502 }), ''), { code: 'no_answer' }],
    [new HttpError(new Response(null, { status: 504 }), ''), { code: 'no_answer' }],
    [new ApiUnavailableError('request-1', NOW), { code: 'unavailable', retryAt: NOW }],
    [new NetworkError('No answer.', 'request-1', undefined), { code: 'no_answer' }],
    [accountChangedError(), { code: 'account_changed' }],
    [new TypeError('The API returned an invalid permissions response.'), { code: 'unexpected' }],
  ])('%s has a case of its own', (error, expected) => {
    expect(permissionFailure(error)).toEqual(expected);
  });
});
