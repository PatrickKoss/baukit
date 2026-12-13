import type { AccentPreset } from '@baukit/ui-tokens';

import { tokens } from '../tokens';

export type AccentPresetId =
  'product' | 'teal' | 'green' | 'plum' | 'pink' | 'red' | 'orange' | 'graphite';

/** The colors the settings offer. The first one is the product's own color. */
export const ACCENT_PRESETS: readonly (AccentPreset & { readonly id: AccentPresetId })[] = [
  { id: 'product', color: tokens.color.background.accent },
  { id: 'teal', color: '#0f766e' },
  { id: 'green', color: '#2e7d32' },
  { id: 'plum', color: '#7b2d8b' },
  { id: 'pink', color: '#be185d' },
  { id: 'red', color: '#b3261e' },
  { id: 'orange', color: '#c2410c' },
  { id: 'graphite', color: '#475569' },
];

/** The name of each color in the languages of the app. */
export const COLOR_NAMES = {
  en: {
    product: 'Blue',
    teal: 'Teal',
    green: 'Green',
    plum: 'Plum',
    pink: 'Pink',
    red: 'Red',
    orange: 'Orange',
    graphite: 'Graphite',
  },
  de: {
    product: 'Blau',
    teal: 'Petrol',
    green: 'Grün',
    plum: 'Pflaume',
    pink: 'Pink',
    red: 'Rot',
    orange: 'Orange',
    graphite: 'Graphit',
  },
} as const satisfies Record<string, Record<AccentPresetId, string>>;
