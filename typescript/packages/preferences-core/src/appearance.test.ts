import { describe, expect, it, vi } from 'vitest';

import {
  appearancePreferenceDefinitions,
  createLastUsedAppearance,
  type AppearanceValues,
  type LastUsedStorage,
} from './appearance.js';
import { definePreferenceRegistry, normalizePreferences } from './definitions.js';

const OPTIONS = {
  presets: ['blue', 'green', 'plum'],
  defaults: { primary: 'blue', secondary: 'green' },
  scope: 'device',
} as const;
const DEFAULTS: AppearanceValues = { mode: 'system', primary: 'blue', secondary: 'green' };

class MapStorage implements LastUsedStorage {
  readonly items = new Map<string, string>();

  getItem(key: string): string | null {
    return this.items.get(key) ?? null;
  }

  setItem(key: string, value: string): void {
    this.items.set(key, value);
  }
}

function lastUsed(storage: LastUsedStorage, onFailure: (error: unknown) => void = vi.fn()) {
  return createLastUsedAppearance({
    storage,
    key: 'app:appearance',
    definitions: appearancePreferenceDefinitions(OPTIONS),
    onFailure,
  });
}

describe('appearancePreferenceDefinitions', () => {
  interface Values extends AppearanceValues {
    readonly language: string;
  }
  const registry = definePreferenceRegistry<Values>({
    ...appearancePreferenceDefinitions(OPTIONS),
    language: { key: 'language', defaultValue: 'system', normalize: String, scope: 'device' },
  });

  it('fills the defaults in a product registry', () => {
    expect(normalizePreferences(registry, undefined)).toEqual({ ...DEFAULTS, language: 'system' });
  });

  it('keeps known values', () => {
    const values = { mode: 'dark', primary: 'plum', secondary: 'blue', language: 'de' } as const;

    expect(normalizePreferences(registry, values)).toEqual(values);
  });

  it.each([undefined, null, 'sepia', 'DARK', 7, {}])('turns the mode %j into system', (mode) => {
    const definitions = appearancePreferenceDefinitions({
      ...OPTIONS,
      defaults: { ...OPTIONS.defaults, mode: 'dark' },
    });

    expect(definitions.mode.normalize(mode)).toBe('system');
  });

  it.each([undefined, null, 'teal', '#123456', 7])(
    'turns the color %j into the default',
    (color) => {
      const definitions = appearancePreferenceDefinitions(OPTIONS);

      expect(definitions.primary.normalize(color)).toBe('blue');
      expect(definitions.secondary.normalize(color)).toBe('green');
    },
  );

  it('accepts hexadecimal colors where the product allows custom colors', () => {
    const { primary } = appearancePreferenceDefinitions({ ...OPTIONS, customColors: true });

    expect(primary.normalize('#12AB56')).toBe('#12ab56');
    expect(primary.normalize('#12ab5')).toBe('blue');
    expect(primary.normalize('plum')).toBe('plum');
  });

  it('rejects a default that is not a preset', () => {
    expect(() =>
      appearancePreferenceDefinitions({
        ...OPTIONS,
        defaults: { primary: 'teal', secondary: 'green' },
      }),
    ).toThrow('Default color "teal" is not one of the presets.');
  });
});

describe('createLastUsedAppearance', () => {
  it('returns the defaults on a new device', () => {
    expect(lastUsed(new MapStorage()).read()).toEqual(DEFAULTS);
  });

  it('returns what an earlier start wrote', () => {
    const storage = new MapStorage();
    const values = { mode: 'dark', primary: 'plum', secondary: 'blue' } as const;
    lastUsed(storage).write(values);

    expect(lastUsed(storage).read()).toEqual(values);
  });

  it('never stores account data', () => {
    const storage = new MapStorage();
    const record = { ...DEFAULTS, subject: 'user-1', email: 'person@example.test' };
    lastUsed(storage).write(record);

    expect([...storage.items.values()].map((item): unknown => JSON.parse(item))).toEqual([
      DEFAULTS,
    ]);
  });

  it('normalizes values an older release stored', () => {
    const storage = new MapStorage();
    storage.setItem('app:appearance', '{"mode":"sepia","primary":"removed","secondary":"plum"}');

    expect(lastUsed(storage).read()).toEqual({ ...DEFAULTS, secondary: 'plum' });
  });

  it.each(['null', '[]', '"dark"', '{}'])('returns the defaults for the stored text %s', (text) => {
    const storage = new MapStorage();
    storage.setItem('app:appearance', text);

    expect(lastUsed(storage).read()).toEqual(DEFAULTS);
  });

  it('reports a failure and goes on with the defaults', () => {
    const blocked = new Error('storage is blocked');
    const onFailure = vi.fn();
    const store = lastUsed(
      {
        getItem: () => {
          throw blocked;
        },
        setItem: () => {
          throw blocked;
        },
      },
      onFailure,
    );

    store.write(DEFAULTS);
    expect(store.read()).toEqual(DEFAULTS);
    expect(onFailure.mock.calls).toEqual([[blocked], [blocked]]);
  });

  it('reports stored text that is not JSON', () => {
    const storage = new MapStorage();
    storage.setItem('app:appearance', '{');
    const onFailure = vi.fn();

    expect(lastUsed(storage, onFailure).read()).toEqual(DEFAULTS);
    expect(onFailure).toHaveBeenCalledWith(expect.any(SyntaxError));
  });
});
