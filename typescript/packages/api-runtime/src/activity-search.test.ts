import { describe, expect, it } from 'vitest';

import {
  activityCredentials,
  EMPTY_ACTIVITY_FORM,
  hasActivityFilter,
  planActivitySearch,
  type ActivityAction,
  type ActivityCredential,
  type ActivityForm,
} from './activity.js';

const ACTIONS: readonly ActivityAction[] = [
  { code: 'item.created', kind: 'items', label: 'Eintrag angelegt' },
  { code: 'item.deleted', kind: 'items', label: 'Eintrag gelöscht' },
  { code: 'file.deleted', kind: 'files', label: 'Große Datei gelöscht' },
];
const LAPTOP = { id: 'token-1', name: 'Laptop', active: true };
const PHONE = { id: 'token-2', name: 'Altes Telefon', active: false };
const HELPER = { id: 'grant-1', name: 'Gelöscht-Helfer', active: true };
const CREDENTIALS = [LAPTOP, PHONE, HELPER];

const plan = (
  form: Partial<ActivityForm>,
  credentials: readonly ActivityCredential[] = CREDENTIALS,
) => planActivitySearch({ ...EMPTY_ACTIVITY_FORM, ...form }, ACTIONS, credentials);
const search = (form: Partial<ActivityForm>) => {
  const result = plan(form);
  return result.status === 'ready' ? result.search : result.status;
};

describe('activity search', () => {
  it('asks for everything when nothing is chosen', () => {
    expect(plan({ text: '  ' })).toEqual({
      status: 'ready',
      search: { period: 'all', actions: undefined, doneBy: undefined },
      match: undefined,
    });
  });

  it.each(['gelöscht', 'GELÖSCHT', 'geloscht', 'gelo\u0308scht', ' lösch '])(
    'finds the same actions for %j',
    (text) => {
      expect(search({ text })).toMatchObject({ actions: ['item.deleted', 'file.deleted'] });
    },
  );

  it('needs every word and reads ß as ss', () => {
    expect(search({ text: 'gelöscht grosse' })).toMatchObject({ actions: ['file.deleted'] });
    expect(search({ text: 'grosse angelegt' })).toBe('no_match');
  });

  it('prefers actions to a token with the same word', () => {
    expect(plan({ text: 'gelöscht' })).toMatchObject({
      match: { kind: 'actions', actions: [{ code: 'item.deleted' }, { code: 'file.deleted' }] },
      search: { doneBy: undefined },
    });
  });

  it('asks for the one token with the text in its name', () => {
    expect(plan({ text: 'telefon', kind: 'items' })).toEqual({
      status: 'ready',
      search: {
        period: 'all',
        actions: ['item.created', 'item.deleted'],
        doneBy: { kind: 'credential', id: PHONE.id },
      },
      match: { kind: 'credential', credential: PHONE },
    });
  });

  it('asks the person to choose between several tokens', () => {
    expect(plan({ text: 'tes' }, [PHONE, { ...LAPTOP, name: 'Tests' }])).toMatchObject({
      status: 'several_credentials',
      credentials: [{ id: PHONE.id }, { id: LAPTOP.id }],
    });
  });

  it('combines the text with the kind and with "done by"', () => {
    const me = { kind: 'session' } as const;
    expect(search({ text: 'gelöscht', kind: 'files', doneBy: me })).toEqual({
      period: 'all',
      actions: ['file.deleted'],
      doneBy: me,
    });
    expect(search({ text: 'angelegt', kind: 'files' })).toBe('no_match');
    expect(search({ text: 'laptop', doneBy: me })).toBe('no_match');
    expect(search({ text: 'laptop', doneBy: { kind: 'credential', id: PHONE.id } })).toBe(
      'no_match',
    );
    expect(search({ text: 'laptop', doneBy: { kind: 'credential', id: LAPTOP.id } })).toMatchObject(
      { doneBy: { id: LAPTOP.id } },
    );
  });

  it('plans no search with more codes than the server takes', () => {
    const many = (count: number) =>
      Array.from({ length: count }, (_, index) => ({
        code: `note.action_${String(index)}`,
        kind: 'notes',
        label: 'Note changed',
      }));
    const form = { ...EMPTY_ACTIVITY_FORM, text: 'note' };
    expect(planActivitySearch(form, many(32), []).status).toBe('ready');
    expect(planActivitySearch(form, many(33), []).status).toBe('too_many_actions');
    const kind = { ...EMPTY_ACTIVITY_FORM, kind: 'notes' };
    expect(planActivitySearch(kind, many(33), []).status).toBe('too_many_actions');
  });

  it('knows whether the form leaves entries out', () => {
    expect(hasActivityFilter({ ...EMPTY_ACTIVITY_FORM, text: ' ' })).toBe(false);
    expect(hasActivityFilter({ ...EMPTY_ACTIVITY_FORM, period: 90 })).toBe(true);
    expect(hasActivityFilter({ ...EMPTY_ACTIVITY_FORM, kind: 'items' })).toBe(true);
    expect(hasActivityFilter({ ...EMPTY_ACTIVITY_FORM, text: 'a' })).toBe(true);
    expect(hasActivityFilter({ ...EMPTY_ACTIVITY_FORM, doneBy: { kind: 'session' } })).toBe(true);
  });

  it('names tokens and agents, also without a label', () => {
    const shared = { permissions: [], createdAt: '', expiresAt: '', active: true };
    expect(
      activityCredentials(
        [{ ...shared, id: 'token-1', name: 'Laptop', displayPrefix: 'pat' }],
        [{ ...shared, id: 'grant-1', clientId: 'https://assistant.example/client.json' }],
      ),
    ).toEqual([
      { id: 'token-1', name: 'Laptop', active: true },
      { id: 'grant-1', name: 'assistant.example', active: true },
    ]);
  });
});
