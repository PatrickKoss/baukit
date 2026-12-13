import { describe, expect, it } from 'vitest';

import {
  accentTint,
  checkAccentPresets,
  checkAccentRoles,
  deriveAccentRoles,
  type AccentRoles,
} from './accent.js';
import { contrastRatio, hexToRgb, rgbToHex, type ThemeName } from './contrast.js';

const SURFACES = {
  light: ['#ffffff', '#f4f6f8', '#e5e7eb'],
  dark: ['#111111', '#1c1f23', '#2a2f36'],
} as const;
const MODES: readonly ThemeName[] = ['light', 'dark'];
const CHANNELS = [0, 32, 64, 96, 128, 160, 192, 224, 255];
const GRID = CHANNELS.flatMap((r) =>
  CHANNELS.flatMap((g) => CHANNELS.map((b) => rgbToHex({ r, g, b }))),
);
const NAMED_COLORS = ['#000000', '#ffffff', '#808080', '#ff0000', '#00ff00', '#0000ff', '#ffff00'];

function hue(color: string): number | undefined {
  const { r, g, b } = hexToRgb(color);
  const highest = Math.max(r, g, b);
  const chroma = highest - Math.min(r, g, b);
  if (chroma < 48) return undefined;
  const sector =
    highest === r ? (g - b) / chroma : highest === g ? 2 + (b - r) / chroma : 4 + (r - g) / chroma;
  return (sector * 60 + 360) % 360;
}

function hueDistance(first: number, second: number): number {
  const distance = Math.abs(first - second);
  return Math.min(distance, 360 - distance);
}

describe.each(MODES)('deriveAccentRoles in %s mode', (mode) => {
  const surfaces = SURFACES[mode];

  it.each([0.08, 0.14, 0.25])(
    'reaches every limit for all sampled colors with a tint of %d',
    (tintRatio) => {
      const failures = [...GRID, ...NAMED_COLORS].flatMap((color) => {
        const roles = deriveAccentRoles({ color, mode, surfaces, tintRatio });
        const backgrounds = surfaces.flatMap((surface) => [
          surface,
          accentTint(color, surface, tintRatio),
        ]);
        const readable =
          contrastRatio(roles.onFill, roles.fill) >= 4.5 &&
          backgrounds.every(
            (background) =>
              contrastRatio(roles.text, background) >= 4.5 &&
              contrastRatio(roles.control, background) >= 3,
          );
        return readable ? [] : [{ color, roles }];
      });

      expect(failures).toEqual([]);
    },
  );

  it('keeps the hue of every sampled color', () => {
    const shifted = GRID.flatMap((color) => {
      const chosen = hue(color);
      const roles = deriveAccentRoles({ color, mode, surfaces });
      return [roles.text, roles.control].flatMap((derived) => {
        const result = hue(derived);
        return chosen === undefined || result === undefined || hueDistance(chosen, result) <= 2
          ? []
          : [{ color, derived }];
      });
    });

    expect(shifted).toEqual([]);
  });

  it('keeps the chosen color as the fill', () => {
    expect(deriveAccentRoles({ color: 'F60', mode, surfaces }).fill).toBe('#ff6600');
  });
});

describe('deriveAccentRoles', () => {
  it('leaves a color alone that already reads', () => {
    expect(deriveAccentRoles({ color: '#1e3a8a', mode: 'light', surfaces: ['#ffffff'] })).toEqual({
      fill: '#1e3a8a',
      onFill: '#ffffff',
      text: '#1e3a8a',
      control: '#1e3a8a',
    });
  });

  it('changes a pale color less for a control than for text', () => {
    const roles = deriveAccentRoles({ color: '#ffcc00', mode: 'light', surfaces: ['#ffffff'] });

    expect(contrastRatio(roles.control, '#ffffff')).toBeLessThan(
      contrastRatio(roles.text, '#ffffff'),
    );
  });

  it('reads on a dark surface in light mode', () => {
    const { text } = deriveAccentRoles({ color: '#000080', mode: 'light', surfaces: ['#101010'] });

    expect(contrastRatio(text, '#101010')).toBeGreaterThanOrEqual(4.5);
  });

  it('rejects an empty list of surfaces and an invalid color', () => {
    expect(() => deriveAccentRoles({ color: '#fff', mode: 'light', surfaces: [] })).toThrow(
      'Accent surfaces must contain at least one color.',
    );
    expect(() =>
      deriveAccentRoles({ color: 'tomato', mode: 'light', surfaces: ['#ffffff'] }),
    ).toThrow(TypeError);
  });
});

describe('checkAccentRoles', () => {
  it('reports every pair below its limit', () => {
    const roles: AccentRoles = {
      fill: '#ffff00',
      onFill: '#ffffff',
      text: '#ffff00',
      control: '#000000',
    };

    expect(
      checkAccentRoles(roles, { surfaces: ['#ffffff'] }).map((failure) => ({
        ...failure,
        ratio: failure.ratio.toFixed(2),
      })),
    ).toEqual([
      { role: 'onFill', background: '#ffff00', minimumRatio: 4.5, ratio: '1.07' },
      { role: 'text', background: '#ffffff', minimumRatio: 4.5, ratio: '1.07' },
      { role: 'text', background: '#ffffdb', minimumRatio: 4.5, ratio: '1.05' },
    ]);
  });
});

describe('checkAccentPresets', () => {
  const presets = [
    { id: 'blue', color: '#005fcc' },
    { id: 'yellow', color: '#ffcc00' },
  ];

  it('accepts presets on readable surfaces', () => {
    expect(checkAccentPresets({ presets, surfaces: SURFACES })).toEqual([]);
  });

  it('names the preset and the mode when surfaces leave no readable color', () => {
    const violations = checkAccentPresets({
      presets,
      surfaces: { light: ['#ffffff'], dark: ['#000000', '#ffffff'] },
    });

    expect(new Set(violations.map(({ preset, mode }) => `${preset} ${mode}`))).toEqual(
      new Set(['blue dark', 'yellow dark']),
    );
    expect(violations.every(({ ratio, minimumRatio }) => ratio < minimumRatio)).toBe(true);
  });

  it('checks the color a preset has in each mode', () => {
    const violations = checkAccentPresets({
      presets: [{ id: 'own', color: { light: '#005fcc', dark: '#66aaff' } }],
      surfaces: { light: ['#000000', '#ffffff'], dark: ['#000000', '#ffffff'] },
      tintRatio: 1,
    });

    expect(
      violations.filter(({ mode }) => mode === 'light').map(({ background }) => background),
    ).toContain('#005fcc');
    expect(
      violations.filter(({ mode }) => mode === 'dark').map(({ background }) => background),
    ).toContain('#66aaff');
  });
});
