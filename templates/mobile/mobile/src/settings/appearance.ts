import { appearancePreferenceDefinitions, type AppearanceValues } from '@baukit/preferences-core';

import { tokens } from '../tokens';
import { ACCENT_PRESETS } from './accent-presets';

export const defaultAppearance: AppearanceValues = {
  mode: 'system',
  primary: 'product',
  secondary: 'product',
};

export const appearanceDefinitions = appearancePreferenceDefinitions({
  presets: ACCENT_PRESETS.map(({ id }) => id),
  defaults: defaultAppearance,
  scope: 'identity',
});

/** The color behind a stored preset id in one mode. */
export function presetColor(id: string, mode: 'light' | 'dark'): string {
  const color =
    ACCENT_PRESETS.find((preset) => preset.id === id)?.color ?? tokens.color.background.accent;
  return typeof color === 'string' ? color : color[mode];
}
