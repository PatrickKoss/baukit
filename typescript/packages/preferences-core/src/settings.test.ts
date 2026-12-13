import { describe, expect, it } from 'vitest';

import {
  checkSettingsGroups,
  requiredSettingsGroups,
  SETTINGS_GROUPS,
  SETTINGS_LABELS,
  type SettingsApp,
  type SettingsGroup,
  type SettingsLocale,
} from './settings.js';

const EVERYTHING: SettingsApp = { notifies: true, connects: true, syncs: true };
const PLAIN: SettingsApp = { notifies: false, connects: false, syncs: false };
const LOCALES: readonly SettingsLocale[] = ['en', 'de', 'es'];

function screen(app: SettingsApp, locale: SettingsLocale = 'en'): SettingsGroup[] {
  return requiredSettingsGroups(app).map((id) => ({
    id,
    label: SETTINGS_LABELS[locale].groups[id],
  }));
}

function problems(groups: readonly SettingsGroup[], app = EVERYTHING): string[] {
  return checkSettingsGroups({ app, locale: 'en', groups }).map(
    ({ group, problem }) => `${group} ${problem}`,
  );
}

describe('requiredSettingsGroups', () => {
  it('lists every shared group for an app that does everything', () => {
    expect(requiredSettingsGroups(EVERYTHING)).toEqual(SETTINGS_GROUPS);
  });

  it('keeps the groups every app needs', () => {
    expect(requiredSettingsGroups(PLAIN)).toEqual(['appearance', 'language', 'privacy', 'about']);
  });
});

describe('checkSettingsGroups', () => {
  it.each(LOCALES)('accepts the shared groups in %s', (locale) => {
    for (const app of [EVERYTHING, PLAIN, { ...PLAIN, syncs: true }]) {
      expect(checkSettingsGroups({ app, locale, groups: screen(app, locale) })).toEqual([]);
    }
  });

  it('accepts product groups between notifications and connections', () => {
    const groups = screen(EVERYTHING);
    groups.splice(3, 0, { id: 'training', label: 'Training' }, { id: 'sound', label: 'Sound' });

    expect(problems(groups)).toEqual([]);
  });

  it('reports a missing group', () => {
    expect(problems(screen(EVERYTHING).filter(({ id }) => id !== 'privacy'))).toEqual([
      'privacy missing',
    ]);
  });

  it('reports a renamed group with the right name', () => {
    const groups = screen(EVERYTHING).map((group) =>
      group.id === 'about' ? { ...group, label: 'About' } : group,
    );

    expect(checkSettingsGroups({ app: EVERYTHING, locale: 'en', groups })).toEqual([
      {
        group: 'about',
        problem: 'renamed',
        message: 'Group "about" is named "About" and must be "About and legal" in en.',
      },
    ]);
  });

  it('reports a group with the name of another language', () => {
    const groups = screen(EVERYTHING, 'de');

    expect(problems(groups)).toContain('appearance renamed');
  });

  it('reports groups in the wrong order', () => {
    const [appearance, language, ...rest] = screen(PLAIN);
    const groups = [language, appearance, ...rest].filter((group) => group !== undefined);

    expect(problems(groups, PLAIN)).toEqual(['appearance misplaced']);
  });

  it('reports a product group outside its place', () => {
    const training = { id: 'training', label: 'Training' };

    expect(problems([training, ...screen(PLAIN)], PLAIN)).toEqual([
      'appearance misplaced',
      'language misplaced',
    ]);
    expect(problems([...screen(PLAIN), training], PLAIN)).toEqual(['training misplaced']);
  });

  it('reports a product group with a shared name', () => {
    const groups = screen(PLAIN);
    groups.splice(2, 0, { id: 'data', label: 'Privacy' });

    expect(problems(groups, PLAIN)).toEqual(['data reserved-label']);
  });

  it('reports a group the app did not declare and a repeated one', () => {
    const groups = screen({ ...PLAIN, syncs: true });
    const last = groups.at(-1);
    if (last !== undefined) groups.push(last);

    expect(problems(groups, PLAIN)).toEqual(['sync undeclared', 'about duplicate']);
  });
});
