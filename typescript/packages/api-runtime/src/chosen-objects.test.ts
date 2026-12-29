import { describe, expect, it } from 'vitest';

import { ApiError, createApiFetch } from './index.js';
import {
  blockedByChoice,
  chosenCounts,
  createPermissionsClient,
  grantChange,
  grantForm,
  invalidGrantFields,
  invalidObjectTypes,
  invalidTokenFields,
  isChoiceFull,
  isGrantChanged,
  MAX_CHOSEN_OBJECTS,
  newToken,
  newTokenForm,
  objectChoice,
  objectTypes,
  permissionFailure,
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
const KNOWN = [READ, WRITE, REPORTS];
const GRANT: AgentGrant = {
  id: 'grant-1',
  clientId: 'assistant',
  permissions: ['items:read'],
  createdAt: '2026-12-01T10:00:00Z',
  expiresAt: '2027-03-01T10:00:00Z',
  active: true,
};
const LIMITED: AgentGrant = { ...GRANT, resources: { item: ['a', 'b'] } };
const TOKEN = { ...newTokenForm(KNOWN), name: 'Backup' };
const only = (...ids: string[]): ObjectChoices => ({ item: { onlyChosen: true, ids } });
const many = (count: number): string[] =>
  Array.from({ length: count }, (_, at) => `id-${String(at)}`);

describe('the choice of objects', () => {
  it('is offered only for a checked permission that a type can limit', () => {
    expect(objectTypes(KNOWN, TOKEN)).toEqual(['item']);
    expect(objectTypes(KNOWN, { ...TOKEN, permissions: ['reports:read'] })).toEqual([]);
    expect(objectTypes([{ ...REPORTS, scope: 'items:read' }], TOKEN)).toEqual([]);
  });

  it('stays visible while it limits, also for a type that no permission names any more', () => {
    const form = grantForm({ ...LIMITED, permissions: [], resources: { folder: ['a'] } });
    expect(objectTypes(KNOWN, form)).toEqual(['folder']);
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

  it('names the checked permissions that it makes useless', () => {
    const permissions = ['items:read', 'reports:read', 'old:read'];
    expect(blockedByChoice(KNOWN, { permissions, objects: {} })).toEqual([]);
    expect(blockedByChoice(KNOWN, { permissions, objects: only('a') })).toEqual([
      'reports:read',
      'old:read',
    ]);
  });
});

describe('a new token', () => {
  it('reaches all objects unless the person limits it', () => {
    expect(newToken(TOKEN)).not.toHaveProperty('resources');
    const undone = { item: { onlyChosen: false, ids: ['a'] } };
    expect(newToken({ ...TOKEN, objects: undone })).not.toHaveProperty('resources');
    expect(newToken({ ...TOKEN, objects: only('a') }).resources).toEqual({ item: ['a'] });
  });

  it.each([
    ['nothing is', []],
    ['too many objects are', many(MAX_CHOSEN_OBJECTS + 1)],
  ])('cannot be saved while %s chosen, and never turns into one for all', (_name, ids) => {
    const form = { ...TOKEN, objects: only(...ids) };
    expect(invalidTokenFields(KNOWN, form)).toEqual(['resources']);
    expect(invalidObjectTypes(form.objects)).toEqual(['item']);
    expect(() => newToken(form)).toThrow(RangeError);
  });

  it('can hold as many objects as the server takes', () => {
    const form = { ...TOKEN, objects: only(...many(MAX_CHOSEN_OBJECTS)) };
    expect(invalidTokenFields(KNOWN, form)).toEqual([]);
  });
});

describe('the objects of a grant', () => {
  it('stay out of the request while nobody changes them', () => {
    const form = { ...grantForm(LIMITED), objects: only('b', 'a') };
    expect(isGrantChanged(LIMITED, form)).toBe(false);
    expect(grantChange(LIMITED, { ...form, label: 'Phone' })).not.toHaveProperty('resources');
    const undone = { item: { onlyChosen: false, ids: ['a'] } };
    expect(isGrantChanged(GRANT, { ...grantForm(GRANT), objects: undone })).toBe(false);
  });

  it.each([
    ['limited', { ...GRANT, resources: null }, only('a'), { item: ['a'] }],
    ['changed', LIMITED, only('a', 'c'), { item: ['a', 'c'] }],
    ['reduced', LIMITED, only('a'), { item: ['a'] }],
    ['opened to all', LIMITED, { item: { onlyChosen: false, ids: ['a', 'b'] } }, null],
  ])('are %s', (_name, grant, objects, resources) => {
    const form = { ...grantForm(grant), objects };
    expect(isGrantChanged(grant, form)).toBe(true);
    expect(grantChange(grant, form).resources).toEqual(resources);
  });

  it('keep the choice for the other types', () => {
    const grant = { ...GRANT, resources: { item: ['a'], folder: ['f'] } };
    const form = grantForm(grant);
    const objects = { ...form.objects, item: { onlyChosen: true, ids: ['b'] } };
    expect(grantChange(grant, { ...form, objects }).resources).toEqual({
      item: ['b'],
      folder: ['f'],
    });
  });

  it('cannot be saved empty, and never turn into all', () => {
    const form = { ...grantForm(LIMITED), objects: only() };
    expect(invalidGrantFields(KNOWN, form)).toEqual(['resources']);
    expect(() => grantChange(LIMITED, form)).toThrow(RangeError);
  });

  it('are counted for the list', () => {
    expect(chosenCounts(LIMITED)).toEqual([{ type: 'item', count: 2 }]);
    expect(chosenCounts(GRANT)).toEqual([]);
    expect(chosenCounts({ resources: null })).toEqual([]);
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
