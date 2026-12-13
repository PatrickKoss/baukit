import type { PreferenceDefinition, PreferenceScope } from './definitions.js';

export type ColorMode = 'system' | 'light' | 'dark';

/** The modes in the order a settings screen lists them. */
export const COLOR_MODES: readonly ColorMode[] = ['system', 'light', 'dark'];

const CUSTOM_COLOR = /^#[\da-f]{6}$/iu;

export interface AppearanceValues {
  readonly mode: ColorMode;
  /** A preset id, or a `#rrggbb` color when the product takes custom colors. */
  readonly primary: string;
  /** A preset id, or a `#rrggbb` color when the product takes custom colors. */
  readonly secondary: string;
}

export interface AppearanceOptions {
  /** The ids of the colors the product offers. */
  readonly presets: readonly string[];
  readonly defaults: {
    /** `system` when left out. */
    readonly mode?: ColorMode;
    readonly primary: string;
    readonly secondary: string;
  };
  readonly scope: PreferenceScope;
  /** Also accepts any `#rrggbb` color. Off when left out. */
  readonly customColors?: boolean;
}

export type AppearancePreferenceDefinitions = {
  readonly [TKey in keyof AppearanceValues]: PreferenceDefinition<
    TKey,
    AppearanceValues[TKey],
    AppearanceValues
  >;
};

/** Returns a known mode unchanged and `system` for anything else. */
export function normalizeColorMode(value: unknown): ColorMode {
  return COLOR_MODES.find((mode) => mode === value) ?? 'system';
}

function accentNormalizer(
  options: AppearanceOptions,
  defaultValue: string,
): (value: unknown) => string {
  if (!options.presets.includes(defaultValue)) {
    throw new RangeError(
      `Default color ${JSON.stringify(defaultValue)} is not one of the presets.`,
    );
  }
  return (value) => {
    if (typeof value !== 'string') return defaultValue;
    if (options.presets.includes(value)) return value;
    return options.customColors === true && CUSTOM_COLOR.test(value)
      ? value.toLowerCase()
      : defaultValue;
  };
}

/**
 * Definitions for the color mode and the two accent colors. Spread them into the product's
 * registry. An unknown mode becomes `system`, an unknown color the product's default.
 */
export function appearancePreferenceDefinitions(
  options: AppearanceOptions,
): AppearancePreferenceDefinitions {
  const { defaults, scope } = options;
  return {
    mode: {
      key: 'mode',
      defaultValue: defaults.mode ?? 'system',
      normalize: normalizeColorMode,
      scope,
    },
    primary: {
      key: 'primary',
      defaultValue: defaults.primary,
      normalize: accentNormalizer(options, defaults.primary),
      scope,
    },
    secondary: {
      key: 'secondary',
      defaultValue: defaults.secondary,
      normalize: accentNormalizer(options, defaults.secondary),
      scope,
    },
  };
}

/** Synchronous device storage, such as `localStorage` in a browser. */
export interface LastUsedStorage {
  getItem(key: string): string | null;
  setItem(key: string, value: string): void;
}

export interface LastUsedAppearance {
  /** The last written appearance, or the defaults. Never throws. */
  read(): AppearanceValues;
  /** Keeps mode, primary and secondary and drops every other field. Never throws. */
  write(values: AppearanceValues): void;
}

export interface LastUsedAppearanceOptions {
  readonly storage: LastUsedStorage;
  readonly key: string;
  readonly definitions: AppearancePreferenceDefinitions;
  /** Receives a storage or parse failure. The app goes on with the defaults. */
  readonly onFailure: (error: unknown) => void;
}

function normalizeAppearance(
  definitions: AppearancePreferenceDefinitions,
  stored: object,
): AppearanceValues {
  const fields: Record<string, unknown> = { ...stored };
  const valueOf = <TValue>(
    definition: { readonly defaultValue: TValue; readonly normalize: (value: unknown) => TValue },
    value: unknown,
  ): TValue => (value === undefined ? definition.defaultValue : definition.normalize(value));
  return {
    mode: valueOf(definitions.mode, fields['mode']),
    primary: valueOf(definitions.primary, fields['primary']),
    secondary: valueOf(definitions.secondary, fields['secondary']),
  };
}

/**
 * Keeps the last used appearance on the device, so the first paint and a signed-out page match the
 * app before any account data loads. It stores the mode and the two colors and nothing else.
 */
export function createLastUsedAppearance(options: LastUsedAppearanceOptions): LastUsedAppearance {
  const { storage, key, definitions, onFailure } = options;
  const readStored = (): object => {
    try {
      const stored: unknown = JSON.parse(storage.getItem(key) ?? '{}');
      return typeof stored === 'object' && stored !== null ? stored : {};
    } catch (error) {
      onFailure(error);
      return {};
    }
  };
  return {
    read: () => normalizeAppearance(definitions, readStored()),
    write: (values) => {
      try {
        storage.setItem(key, JSON.stringify(normalizeAppearance(definitions, values)));
      } catch (error) {
        onFailure(error);
      }
    },
  };
}
