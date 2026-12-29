import { describe, expect, it } from 'vitest';

import { createApiFetch } from './index.js';
import {
  askFirstChoices,
  createPermissionsClient,
  grantChange,
  grantForm,
  isGrantChanged,
  newToken,
  newTokenForm,
  type AgentGrant,
  type Permission,
} from './permissions.js';

const READ: Permission = { scope: 'items:read', action: 'read', onByDefault: true };
const DELETE: Permission = { scope: 'items:delete', action: 'delete', onByDefault: false };
const SEND: Permission = { scope: 'invites:send', action: 'send', onByDefault: false };
const OLD_SERVER = [READ, DELETE, SEND];
const KNOWN = [READ, { ...DELETE, askable: true }, { ...SEND, askable: true }];
const OLD_GRANT: AgentGrant = {
  id: 'grant-1',
  clientId: 'assistant',
  permissions: ['items:read', 'items:delete'],
  createdAt: '2026-12-01T10:00:00Z',
  expiresAt: '2027-03-01T10:00:00Z',
  active: true,
};
const GRANT: AgentGrant = { ...OLD_GRANT, askFirst: ['items:delete'] };
const ALL = ['items:read', 'items:delete', 'invites:send'];
const TOKEN = { ...newTokenForm(KNOWN), name: 'Backup', permissions: ALL };

describe('"ask me first" of a new token', () => {
  it('is off, and the user can switch it on for each permission that can ask', () => {
    expect(askFirstChoices(KNOWN, TOKEN)).toEqual([
      { scope: 'items:delete', asks: false },
      { scope: 'invites:send', asks: false },
    ]);
    expect(newToken(KNOWN, TOKEN).askFirst).toEqual([]);
    const form = { ...TOKEN, askFirst: { 'items:delete': true } };
    expect(newToken(KNOWN, form).askFirst).toEqual(['items:delete']);
  });

  it('goes away together with its permission', () => {
    const form = { ...TOKEN, permissions: ['items:read'], askFirst: { 'items:delete': true } };
    expect(askFirstChoices(KNOWN, form)).toEqual([]);
    expect(newToken(KNOWN, form)).not.toHaveProperty('askFirst');
  });

  it('is not saved for a permission that a choice of objects closes', () => {
    const known = [{ ...READ, within: 'item' }, ...KNOWN.slice(1)];
    const objects = { item: { onlyChosen: true, ids: ['item-1'] } };
    const form = { ...TOKEN, objects, askFirst: { 'items:delete': true } };
    expect(newToken(known, form)).toMatchObject({ permissions: ['items:read'] });
    expect(newToken(known, form)).not.toHaveProperty('askFirst');
  });
});

describe('"ask me first" of a grant', () => {
  it('starts on for an added permission and says so in the change', () => {
    const form = { ...grantForm({ ...GRANT, askFirst: [] }), permissions: ALL };
    expect(askFirstChoices(KNOWN, form, { ...GRANT, askFirst: [] })).toEqual([
      { scope: 'items:delete', asks: false },
      { scope: 'invites:send', asks: true },
    ]);
    expect(grantChange(KNOWN, { ...GRANT, askFirst: [] }, form).askFirst).toEqual(['invites:send']);
    const off = { ...form, askFirst: { 'invites:send': false } };
    expect(grantChange(KNOWN, { ...GRANT, askFirst: [] }, off).askFirst).toEqual([]);
  });

  it('is a change of its own, and choosing the saved value again is none', () => {
    const form = grantForm(GRANT);
    const off = { ...form, askFirst: { 'items:delete': false } };
    expect(isGrantChanged(KNOWN, GRANT, off)).toBe(true);
    expect(grantChange(KNOWN, GRANT, off).askFirst).toEqual([]);
    const same = { ...form, askFirst: { 'items:delete': true } };
    expect(isGrantChanged(KNOWN, GRANT, same)).toBe(false);
    expect(grantChange(KNOWN, GRANT, { ...same, label: 'Helper' })).not.toHaveProperty('askFirst');
  });

  it('keeps a saved question that the list of permissions does not explain', () => {
    const permissions = [...GRANT.permissions, 'invites:send', 'letters:send'];
    const grant = { ...GRANT, permissions, askFirst: ['invites:send', 'letters:send'] };
    const known = [READ, { ...DELETE, askable: true }, SEND];
    const form = { ...grantForm(grant), askFirst: { 'items:delete': true } };
    expect(grantChange(known, grant, form).askFirst).toEqual([
      'items:delete',
      'invites:send',
      'letters:send',
    ]);
    const removed = { ...form, permissions: ['items:delete', 'invites:send'] };
    expect(grantChange(known, grant, removed).askFirst).toEqual(['items:delete', 'invites:send']);
  });
});

describe('a server that cannot keep "ask me first"', () => {
  it('gets no such field and the form offers no choice', () => {
    expect(askFirstChoices(OLD_SERVER, TOKEN)).toEqual([]);
    const asked = { ...TOKEN, askFirst: { 'items:delete': true } };
    expect(newToken(OLD_SERVER, asked)).not.toHaveProperty('askFirst');
    const form = { ...grantForm(OLD_GRANT), permissions: ALL };
    for (const known of [OLD_SERVER, KNOWN]) {
      expect(askFirstChoices(known, form, OLD_GRANT)).toEqual([]);
      expect(grantChange(known, OLD_GRANT, form)).not.toHaveProperty('askFirst');
    }
  });

  it.each([
    [{ ...GRANT, askFirst: 'items:delete' }, false],
    [GRANT, true],
  ])('is told apart from a broken answer', async (grant, isReadable) => {
    const client = createPermissionsClient(
      createApiFetch({
        baseUrl: 'https://api.example.test',
        environment: 'test',
        retry: false,
        fetch: () => Promise.resolve(Response.json([grant])),
      }),
    );
    const grants = client.agentGrants();
    if (isReadable) await expect(grants).resolves.toEqual([grant]);
    else await expect(grants).rejects.toThrow(TypeError);
  });
});
