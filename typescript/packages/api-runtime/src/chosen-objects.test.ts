import { describe, expect, it } from 'vitest';

import { ApiError, createApiFetch } from './index.js';
import {
  chosenCounts,
  createPermissionsClient,
  grantChange,
  grantForm,
  hasUnknownLimit,
  invalidGrantFields,
  invalidObjectTypes,
  invalidTokenFields,
  isChoiceFull,
  isClosedByChoice,
  isGrantChanged,
  lostChoices,
  MAX_CHOSEN_OBJECTS,
  newToken,
  newTokenForm,
  objectChoice,
  objectTypes,
  permissionFailure,
  usablePermissions,
  withObject,
  type AgentGrant,
  type ObjectChoices,
  type Permission,
} from './permissions.js';

const READ: Permission = {
  scope: 'items:read',
  action: 'read',
  onByDefault: true,
  within: 'item',
};
const WRITE: Permission = { ...READ, scope: 'items:write', action: 'write', onByDefault: false };
const REPORTS: Permission = { scope: 'reports:read', action: 'read', onByDefault: false };
const FOLDERS: Permission = { ...READ, scope: 'folders:read', within: 'folder' };
const SPEND: Permission = { scope: 'items:spend', action: 'spend', onByDefault: false };
const KNOWN = [READ, WRITE, REPORTS, FOLDERS, SPEND];
const GRANT: AgentGrant = {
  id: 'grant-1',
  clientId: 'assistant',
  permissions: ['items:read'],
  createdAt: '2026-12-01T10:00:00Z',
  expiresAt: '2027-03-01T10:00:00Z',
  active: true,
};
const LIMITED: AgentGrant = { ...GRANT, resources: { item: ['a', 'b'] } };
const TOKEN = { ...newTokenForm(KNOWN), name: 'Backup', permissions: ['items:read'] };
const only = (...ids: string[]): ObjectChoices => ({ item: { onlyChosen: true, ids } });
const many = (count: number): string[] =>
  Array.from({ length: count }, (_, at) => `id-${String(at)}`);

describe('the choice of objects', () => {
  it('is offered only for a checked permission that a type can limit', () => {
    expect(objectTypes(KNOWN, TOKEN)).toEqual(['item']);
    expect(objectTypes(KNOWN, { ...TOKEN, permissions: ['reports:read'] })).toEqual([]);
    expect(objectTypes([{ ...REPORTS, scope: 'items:read' }], TOKEN)).toEqual([]);
  });

  it('adds and removes single objects and stops at the most that the server takes', () => {
    const empty = objectChoice({ objects: only() }, 'item');
    const two = withObject(withObject(empty, 'a', true), 'b', true);
    expect(withObject(two, 'a', true).ids).toEqual(['a', 'b']);
    expect(withObject(two, 'a', false).ids).toEqual(['b']);

    const full = { onlyChosen: true, ids: many(MAX_CHOSEN_OBJECTS) };
    expect(isChoiceFull(two)).toBe(false);
    expect(isChoiceFull(full)).toBe(true);
    expect(withObject(full, 'one more', true)).toBe(full);
    expect(withObject(full, 'id-0', false).ids).toHaveLength(MAX_CHOSEN_OBJECTS - 1);
  });

  it('closes the permissions of other types and without a type, but no unknown one', () => {
    const permissions = ['items:read', 'reports:read', 'old:read'];
    const open = { permissions, objects: {} };
    expect(usablePermissions(KNOWN, open)).toEqual(permissions);
    expect(isClosedByChoice(KNOWN, open, 'reports:read')).toBe(false);

    const limited = { permissions, objects: only('a') };
    expect(usablePermissions(KNOWN, limited)).toEqual(['items:read', 'old:read']);
    expect(isClosedByChoice(KNOWN, limited, 'items:write')).toBe(false);
    expect(isClosedByChoice(KNOWN, limited, 'folders:read')).toBe(true);
  });

  it('opens a second type when that one is limited too', () => {
    const permissions = ['items:read', 'folders:read'];
    const objects = { ...only('a'), folder: { onlyChosen: true, ids: ['f'] } };
    expect(objectTypes(KNOWN, { permissions, objects })).toEqual(['item', 'folder']);
    expect(usablePermissions(KNOWN, { permissions, objects: only('a') })).toEqual(['items:read']);
    expect(usablePermissions(KNOWN, { permissions, objects })).toEqual(permissions);
  });

  it('is lost with the last permission that uses it, and says when all objects open', () => {
    const lost = (permissions: string[], objects: ObjectChoices = only('a')) =>
      lostChoices(KNOWN, { permissions, objects });
    expect(lost(['items:write'])).toEqual({ types: [], opensAll: false });
    expect(lost(['reports:read'])).toEqual({ types: ['item'], opensAll: true });
    expect(lost(['reports:read'], only())).toEqual({ types: ['item'], opensAll: true });
    expect(lost([])).toEqual({ types: ['item'], opensAll: false });
    const folder = { onlyChosen: true, ids: ['f'] };
    expect(lost(['folders:read'], { ...only('a'), folder })).toEqual({
      types: ['item'],
      opensAll: false,
    });
    const undone = { item: { onlyChosen: false, ids: ['a'] } };
    expect(lost(['reports:read'], undone)).toEqual({ types: [], opensAll: false });
  });
});

describe('a new token', () => {
  it('reaches all objects unless the person limits it', () => {
    expect(newToken(KNOWN, TOKEN)).not.toHaveProperty('resources');
    const undone = { item: { onlyChosen: false, ids: ['a'] } };
    expect(newToken(KNOWN, { ...TOKEN, objects: undone })).not.toHaveProperty('resources');
    expect(newToken(KNOWN, { ...TOKEN, objects: only('a') }).resources).toEqual({ item: ['a'] });
  });

  it.each([
    ['nothing is', []],
    ['too many objects are', many(MAX_CHOSEN_OBJECTS + 1)],
  ])('cannot be saved while %s chosen, and never turns into one for all', (_name, ids) => {
    const form = { ...TOKEN, objects: only(...ids) };
    expect(invalidTokenFields(KNOWN, form)).toEqual(['resources']);
    expect(invalidObjectTypes(KNOWN, form)).toEqual(['item']);
    expect(() => newToken(KNOWN, form)).toThrow(RangeError);
  });

  it('leaves closed permissions out, and asks for nothing that only they need', () => {
    const permissions = ['items:read', 'items:spend', 'reports:read'];
    const form = { ...TOKEN, permissions, objects: only('a') };
    expect(invalidTokenFields(KNOWN, form)).toEqual([]);
    expect(newToken(KNOWN, form).permissions).toEqual(['items:read']);
    expect(invalidTokenFields(KNOWN, { ...form, objects: {} })).toEqual(['spendLimitPerDay']);
  });

  it('can hold as many objects as the server takes', () => {
    const form = { ...TOKEN, objects: only(...many(MAX_CHOSEN_OBJECTS)) };
    expect(invalidTokenFields(KNOWN, form)).toEqual([]);
  });
});

describe('the objects of a grant', () => {
  it('stay out of the request while nobody changes them', () => {
    const form = { ...grantForm(LIMITED), objects: only('b', 'a') };
    expect(isGrantChanged(KNOWN, LIMITED, form)).toBe(false);
    expect(grantChange(KNOWN, LIMITED, { ...form, label: 'Phone' })).not.toHaveProperty(
      'resources',
    );
    const undone = { item: { onlyChosen: false, ids: ['a'] } };
    expect(isGrantChanged(KNOWN, GRANT, { ...grantForm(GRANT), objects: undone })).toBe(false);
  });

  it.each([
    ['limited', { ...GRANT, resources: null }, only('a'), { item: ['a'] }],
    ['changed', LIMITED, only('a', 'c'), { item: ['a', 'c'] }],
    ['reduced', LIMITED, only('a'), { item: ['a'] }],
    ['opened to all', LIMITED, { item: { onlyChosen: false, ids: ['a', 'b'] } }, null],
  ])('are %s', (_name, grant, objects, resources) => {
    const form = { ...grantForm(grant), objects };
    expect(isGrantChanged(KNOWN, grant, form)).toBe(true);
    expect(grantChange(KNOWN, grant, form).resources).toEqual(resources);
  });

  it('keep the choice for the other types', () => {
    const grant = { ...GRANT, resources: { item: ['a'], folder: ['f'] } };
    const form = { ...grantForm(grant), permissions: ['items:read', 'folders:read'] };
    const objects = { ...form.objects, item: { onlyChosen: true, ids: ['b'] } };
    expect(grantChange(KNOWN, grant, { ...form, objects }).resources).toEqual({
      item: ['b'],
      folder: ['f'],
    });
  });

  it('go away together with the last permission that uses them', () => {
    const form = { ...grantForm(LIMITED), permissions: ['reports:read'] };
    expect(isGrantChanged(KNOWN, LIMITED, form)).toBe(true);
    expect(grantChange(KNOWN, LIMITED, form)).toMatchObject({
      permissions: ['reports:read'],
      resources: null,
    });
    const both = {
      ...GRANT,
      permissions: ['items:read', 'folders:read'],
      resources: { item: ['a'], folder: ['f'] },
    };
    const less = { ...grantForm(both), permissions: ['folders:read'] };
    expect(grantChange(KNOWN, both, less)).toMatchObject({
      permissions: ['folders:read'],
      resources: { folder: ['f'] },
    });
  });

  describe('of a type that this client does not know', () => {
    const grant: AgentGrant = {
      ...GRANT,
      permissions: ['items:read', 'notes:read'],
      resources: { note: ['n', 'm'] },
    };
    const start = grantForm(grant);

    it.each([
      ['the name changes', { label: 'Phone' }],
      ['a permission is added', { permissions: [...grant.permissions, 'items:write'] }],
      ['a permission is removed', { permissions: ['notes:read'] }],
      ['every known and unknown permission is removed', { permissions: [] }],
    ])('stay as they are when %s', (_name, patch) => {
      const form = { ...start, ...patch };
      expect(hasUnknownLimit(KNOWN, form)).toBe(true);
      expect(lostChoices(KNOWN, form)).toEqual({ types: [], opensAll: false });
      expect(objectTypes(KNOWN, form)).not.toContain('note');
      expect(invalidGrantFields(KNOWN, form)).toEqual([]);
      expect(grantChange(KNOWN, grant, form)).not.toHaveProperty('resources');
    });

    it('keep the unknown permission and close the known ones', () => {
      const change = grantChange(KNOWN, grant, { ...start, label: 'Phone' });
      expect(change.permissions).toEqual(['notes:read']);
    });

    it('go back unchanged beside a new choice, also when they are more than this client allows', () => {
      const note = many(MAX_CHOSEN_OBJECTS + 1);
      const large = { ...grant, resources: { note } };
      const form = { ...grantForm(large), objects: { ...grantForm(large).objects, ...only('a') } };
      expect(grantChange(KNOWN, large, form)).toMatchObject({
        permissions: ['items:read', 'notes:read'],
        resources: { item: ['a'], note },
      });
    });
  });

  it('stay while a permission is checked that this client does not know', () => {
    const grant = { ...LIMITED, permissions: ['items:read', 'items:share'] };
    const form = { ...grantForm(grant), permissions: ['items:share'] };
    expect(objectTypes(KNOWN, form)).toEqual(['item']);
    expect(lostChoices(KNOWN, form).types).toEqual([]);
    expect(grantChange(KNOWN, grant, form)).not.toHaveProperty('resources');
    expect(grantChange(KNOWN, grant, form).permissions).toEqual(['items:share']);

    const opened = { ...form, objects: { item: { onlyChosen: false, ids: ['a'] } } };
    expect(objectTypes(KNOWN, opened)).toEqual(['item']);
    expect(grantChange(KNOWN, grant, opened).resources).toBeNull();
  });

  it('take the permissions that they close out of the grant', () => {
    const grant = { ...GRANT, permissions: ['items:read', 'reports:read'] };
    const form = { ...grantForm(grant), objects: only('a') };
    expect(grantChange(KNOWN, grant, form)).toMatchObject({
      permissions: ['items:read'],
      resources: { item: ['a'] },
    });
  });

  it('cannot be saved empty, and never turn into all', () => {
    const form = { ...grantForm(LIMITED), objects: only() };
    expect(invalidGrantFields(KNOWN, form)).toEqual(['resources']);
    expect(() => grantChange(KNOWN, LIMITED, form)).toThrow(RangeError);
  });

  it('are counted for the list', () => {
    expect(chosenCounts(LIMITED)).toEqual([{ type: 'item', count: 2 }]);
    expect(chosenCounts(GRANT)).toEqual([]);
    expect(chosenCounts({ resources: null })).toEqual([]);
  });

  it('do not send resources: null after a round-trip through onlyChosen back to all', () => {
    const start = grantForm(GRANT);
    const narrowed = { ...start, objects: only('a') };
    const backToAll = {
      ...narrowed,
      label: 'Phone',
      objects: { item: { onlyChosen: false, ids: ['a'] } },
    };
    expect(grantChange(KNOWN, GRANT, backToAll)).not.toHaveProperty('resources');

    const limitedStart = grantForm(LIMITED);
    const opened = {
      ...limitedStart,
      objects: { item: { onlyChosen: false, ids: ['a', 'b'] } },
    };
    const backToLimited = {
      ...opened,
      label: 'Phone',
      objects: { item: { onlyChosen: true, ids: ['b', 'a'] } },
    };
    expect(grantChange(KNOWN, LIMITED, backToLimited)).not.toHaveProperty('resources');
  });

  it('warn and send resources: null when the last narrowing permission is unchecked, and restore the limit if rechecked', () => {
    const form = {
      ...grantForm(LIMITED),
      permissions: ['items:read', 'reports:read'],
    };
    expect(usablePermissions(KNOWN, form)).toEqual(['items:read']);
    const withoutItems = { ...form, permissions: ['reports:read'] };
    expect(lostChoices(KNOWN, withoutItems)).toEqual({ types: ['item'], opensAll: true });
    expect(grantChange(KNOWN, LIMITED, withoutItems)).toMatchObject({
      permissions: ['reports:read'],
      resources: null,
    });

    const rechecked = { ...withoutItems, permissions: ['reports:read', 'items:read'] };
    expect(lostChoices(KNOWN, rechecked)).toEqual({ types: [], opensAll: false });
    expect(usablePermissions(KNOWN, rechecked)).toEqual(['items:read']);
    expect(isGrantChanged(KNOWN, LIMITED, rechecked)).toBe(false);
  });
});

function clientFor(...answers: readonly unknown[]) {
  const urls: URL[] = [];
  const waiting = [...answers];
  const fetch = createApiFetch({
    baseUrl: 'https://api.example.test',
    environment: 'test',
    fetch: (input) => {
      urls.push(new URL(new Request(input).url));
      return Promise.resolve(Response.json(waiting.shift()));
    },
  });
  return { client: createPermissionsClient(fetch), urls };
}

describe('the client', () => {
  it('reads the type of a permission and the objects of a grant', async () => {
    const answer = { version: 1, permissions: KNOWN };
    await expect(clientFor(answer).client.permissions()).resolves.toEqual(KNOWN);
    const grants = [LIMITED, { ...GRANT, resources: null }, GRANT];
    await expect(clientFor(grants).client.agentGrants()).resolves.toEqual(grants);
  });

  it.each([
    ['an empty list', { item: [] }],
    ['no type', {}],
    ['something else', ['a']],
    ['an ID that is no text', { item: [1] }],
  ])('refuses a grant with %s instead of showing it as one for all', async (_name, resources) => {
    const { client } = clientFor([{ ...GRANT, resources }]);
    await expect(client.agentGrants()).rejects.toThrow(TypeError);
  });

  it('searches one page of objects', async () => {
    const page = { items: [{ id: 'a', name: 'Tea & milk' }], nextCursor: 'next/1' };
    const { client, urls } = clientFor(page, page, page);
    await expect(client.selectableObjects('item', {})).resolves.toEqual(page);
    await client.selectableObjects('a/b', { search: ' Tea & milk ', cursor: 'next/1' });
    await client.selectableObjects('item', { search: ' ' });
    expect(urls.map(({ pathname, search }) => pathname + search)).toEqual([
      '/selectable/item',
      '/selectable/a%2Fb?search=Tea%20%26%20milk&cursor=next%2F1',
      '/selectable/item',
    ]);
  });

  it('reads the names of chosen objects from every page and keeps the ones that are gone', async () => {
    const { client, urls } = clientFor(
      { items: [{ id: 'c', name: 'Cocoa' }], nextCursor: 'next' },
      { items: [{ id: 'a', name: 'Tea' }], nextCursor: null },
    );
    await expect(client.chosenObjects('item', ['a', 'b', 'c'])).resolves.toEqual([
      { id: 'a', name: 'Tea' },
      { id: 'b', name: undefined },
      { id: 'c', name: 'Cocoa' },
    ]);
    expect(urls.map(({ searchParams }) => Object.fromEntries(searchParams))).toEqual([
      { ids: 'a,b,c' },
      { ids: 'a,b,c', cursor: 'next' },
    ]);
  });

  it('asks for no names without a chosen object and stops when a page brings nothing new', async () => {
    const none = clientFor();
    await expect(none.client.chosenObjects('item', [])).resolves.toEqual([]);
    expect(none.urls).toEqual([]);

    const page = { items: [{ id: 'a', name: 'Tea' }], nextCursor: 'same' };
    const looping = clientFor(page, page, page);
    await looping.client.chosenObjects('item', ['a', 'b']);
    expect(looping.urls).toHaveLength(2);
  });

  it.each([
    [{ items: [{ id: 'a' }] }],
    [{ items: [{ id: '', name: 'Tea' }] }],
    [{ items: [], nextCursor: 1 }],
    [[]],
  ])('refuses the page %j', async (page) => {
    const { client } = clientFor(page);
    await expect(client.selectableObjects('item', {})).rejects.toThrow(TypeError);
  });

  it('turns a refused choice into the field to mark', () => {
    const body = { code: 'invalid_resources', message: 'x', requestId: 'r', details: {} };
    expect(permissionFailure(new ApiError({ error: body }, 400))).toEqual({
      code: 'invalid_fields',
      fields: ['resources'],
    });
  });
});
