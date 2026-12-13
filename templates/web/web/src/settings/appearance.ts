import {
  appearancePreferenceDefinitions,
  createLastUsedAppearance,
  type AppearanceValues,
} from '@baukit/preferences-core';
import { deriveAccentRoles, type AccentRoles } from '@baukit/ui-tokens';

import { createDeviceValue } from '../device-value';
import { PRODUCT_NAME } from '../product';
import { ACCENT_PRESETS, ACCENT_SURFACES, PRODUCT_COLOR, type Scheme } from './accent-presets';

export const DEFAULT_APPEARANCE: AppearanceValues = {
  mode: 'system',
  primary: 'product',
  secondary: 'product',
};

const lastUsed = createLastUsedAppearance({
  storage: {
    getItem: (key) => localStorage.getItem(key),
    setItem: (key, value) => {
      localStorage.setItem(key, value);
    },
  },
  key: `${PRODUCT_NAME}:appearance:v1`,
  definitions: appearancePreferenceDefinitions({
    presets: ACCENT_PRESETS.map(({ id }) => id),
    defaults: DEFAULT_APPEARANCE,
    scope: 'device',
  }),
  onFailure: () => undefined,
});

/** This browser's appearance. It holds no account data, so it also applies while signed out. */
export const appearance = createDeviceValue(lastUsed.read(), (values) => {
  lastUsed.write(values);
});

/** The color behind a preset id in one mode. */
export function presetColor(id: string, scheme: Scheme): string {
  const color = ACCENT_PRESETS.find((preset) => preset.id === id)?.color ?? PRODUCT_COLOR;
  return typeof color === 'string' ? color : color[scheme];
}

function accentVariables(values: AppearanceValues, scheme: Scheme): Record<string, string> {
  const roles = (id: string): AccentRoles =>
    deriveAccentRoles({
      color: presetColor(id, scheme),
      mode: scheme,
      surfaces: ACCENT_SURFACES[scheme],
    });
  const primary = roles(values.primary);
  const secondary = roles(values.secondary);
  return {
    '--bk-color-background-accent': primary.fill,
    '--bk-color-text-on-accent': primary.onFill,
    '--app-color-accent-text': primary.text,
    '--app-color-accent-control': primary.control,
    '--app-color-secondary': secondary.fill,
    '--app-color-on-secondary': secondary.onFill,
    '--app-color-secondary-control': secondary.control,
  };
}

/** Sets the mode and the accent colors on the page. The product's own colors stay in the CSS. */
export function applyAppearance(root: HTMLElement, values: AppearanceValues, dark: boolean): void {
  const systemScheme = dark ? 'dark' : 'light';
  const scheme = values.mode === 'system' ? systemScheme : values.mode;
  root.dataset['theme'] = scheme;
  const keepsProductColors =
    values.primary === DEFAULT_APPEARANCE.primary &&
    values.secondary === DEFAULT_APPEARANCE.secondary;
  for (const [name, value] of Object.entries(accentVariables(values, scheme))) {
    if (keepsProductColors) root.style.removeProperty(name);
    else root.style.setProperty(name, value);
  }
}
