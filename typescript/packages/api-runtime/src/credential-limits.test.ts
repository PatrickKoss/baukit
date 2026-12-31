import { afterEach, describe, expect, it, vi } from 'vitest';

import { ApiError } from './index.js';
import {
  grantChange,
  grantForm,
  invalidGrantFields,
  invalidTokenFields,
  isGrantChanged,
  limitFields,
  needsSpendLimit,
  newToken,
  newTokenForm,
  nextLimitReset,
  permissionFailure,
  type AgentGrant,
  type Permission,
} from './permissions.js';

const READ: Permission = { scope: 'items:read', action: 'read', onByDefault: true };
const SPEND: Permission = { scope: 'credits:spend', action: 'spend', onByDefault: false };
const KNOWN = [READ, SPEND];
const GRANT: AgentGrant = {
  id: 'grant-1',
  clientId: 'assistant',
  permissions: ['items:read'],
  createdAt: '2026-12-01T10:00:00Z',
  expiresAt: '2027-03-01T10:00:00Z',
  active: true,
};
const LIMITED = { ...GRANT, writeLimitPerDay: 20, spendLimitPerDay: 50 };
const TOKEN = { ...newTokenForm(KNOWN), name: 'Backup' };

afterEach(() => {
  vi.useRealTimers();
});

describe('the daily limits of a new token', () => {
  it('are left out of the request when they are empty', () => {
    expect(newToken(KNOWN, { ...TOKEN, name: ' Backup ', writeLimitPerDay: ' ' })).toEqual({
      name: 'Backup',
      permissions: ['items:read'],
      expiresInDays: 90,
    });
  });

  it('are sent as numbers', () => {
    const form = { ...TOKEN, writeLimitPerDay: ' 20 ', spendLimitPerDay: '4294967295' };
    expect(invalidTokenFields(KNOWN, form)).toEqual([]);
    expect(newToken(KNOWN, form)).toMatchObject({
      writeLimitPerDay: 20,
      spendLimitPerDay: 4294967295,
    });
  });

  it.each(['0', '-1', '1.5', '1,000', '1e3', '0x10', '4294967296', 'ten'])(
    'refuse %s and never turn it into no limit',
    (text) => {
      const form = { ...TOKEN, writeLimitPerDay: text };
      expect(invalidTokenFields(KNOWN, form)).toEqual(['writeLimitPerDay']);
      expect(() => newToken(KNOWN, form)).toThrow(RangeError);
    },
  );
});

describe('a permission that spends', () => {
  const permissions = ['items:read', 'credits:spend'];

  it('needs a daily spending limit in a new token and in a grant', () => {
    expect(needsSpendLimit(KNOWN, ['items:read'])).toBe(false);
    expect(needsSpendLimit(KNOWN, permissions)).toBe(true);
    for (const spendLimitPerDay of ['', '0']) {
      const limits = { permissions, spendLimitPerDay };
      expect(invalidTokenFields(KNOWN, { ...TOKEN, ...limits })).toEqual(['spendLimitPerDay']);
      expect(invalidGrantFields(KNOWN, { ...grantForm(GRANT), ...limits })).toEqual([
        'spendLimitPerDay',
      ]);
    }
    const limits = { permissions, spendLimitPerDay: '5' };
    expect(invalidTokenFields(KNOWN, { ...TOKEN, ...limits })).toEqual([]);
    expect(invalidGrantFields(KNOWN, { ...grantForm(GRANT), ...limits })).toEqual([]);
  });

  it('is what brings the spending limit into a form, or a limit that is already there', () => {
    expect(limitFields(KNOWN)).toEqual(['writeLimitPerDay', 'spendLimitPerDay']);
    expect(limitFields([READ])).toEqual(['writeLimitPerDay']);
    expect(limitFields([READ], LIMITED)).toEqual(['writeLimitPerDay', 'spendLimitPerDay']);
  });
});

describe('the daily limits of a grant', () => {
  it('stay out of the request while nobody changes them', () => {
    const form = { ...grantForm(LIMITED), writeLimitPerDay: ' 020 ' };
    expect(isGrantChanged(KNOWN, LIMITED, form)).toBe(false);
    const change = grantChange(KNOWN, LIMITED, { ...form, label: 'Phone' });
    expect(change).not.toHaveProperty('writeLimitPerDay');
    expect(change).not.toHaveProperty('spendLimitPerDay');
  });

  it.each([
    ['set', GRANT, { writeLimitPerDay: '20' }, { writeLimitPerDay: 20 }],
    ['changed', LIMITED, { spendLimitPerDay: '60' }, { spendLimitPerDay: 60 }],
    ['removed', LIMITED, { writeLimitPerDay: '' }, { writeLimitPerDay: null }],
  ])('are %s one by one', (_name, grant, texts, expected) => {
    const form = { ...grantForm(grant), ...texts };
    expect(isGrantChanged(KNOWN, grant, form)).toBe(true);
    const { permissions, expiresAt } = grant;
    expect(grantChange(KNOWN, grant, form)).toEqual({
      label: null,
      permissions,
      expiresAt,
      ...expected,
    });
  });

  it('do not disappear because of a text that is no limit', () => {
    const form = { ...grantForm(LIMITED), writeLimitPerDay: 'x' };
    expect(isGrantChanged(KNOWN, LIMITED, form)).toBe(true);
    expect(() => grantChange(KNOWN, LIMITED, form)).toThrow(RangeError);
  });
});

describe('the day of a limit', () => {
  it.each([
    ['2026-12-31T00:00:00Z', '2027-01-01T00:00:00.000Z'],
    ['2026-12-31T23:59:59.999Z', '2027-01-01T00:00:00.000Z'],
  ])('that has %s ends at midnight in UTC', (now, reset) => {
    expect(new Date(nextLimitReset(Date.parse(now))).toISOString()).toBe(reset);
  });

  it('ends at midnight in UTC also when the refusal does not say when', () => {
    vi.useFakeTimers({ now: Date.parse('2026-12-31T12:00:00Z') });
    const body = { code: 'grant_limit_reached', message: 'x', requestId: 'r', details: {} };
    expect(permissionFailure(new ApiError({ error: body }, 429))).toEqual({
      code: 'daily_limit_reached',
      resetAt: Date.parse('2027-01-01T00:00:00Z'),
    });
  });
});
