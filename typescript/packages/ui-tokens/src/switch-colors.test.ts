import fc from 'fast-check';
import { describe, expect, it } from 'vitest';

import { contrastRatio, hexToRgb, relativeLuminance, rgbToHex } from './contrast.js';
import { luminanceContrast } from './luminance-contrast.js';
import { deriveSwitchColors, type SwitchColorInput } from './switch-colors.js';

const CARDS = { light: '#ffffff', dark: '#1c1c1e' } as const;
const LIMIT = 3;
const CLEARLY_ABOVE = 3.1;
const CLEARLY_BELOW = 2.95;
const RUNS = { numRuns: 500 };

const channel = fc.integer({ min: 0, max: 255 });
const color = fc.record({ r: channel, g: channel, b: channel }).map(rgbToHex);
const card = fc.constantFrom(CARDS.light, '#f4f6f8', CARDS.dark, '#000000', '#111111');
const GRAYS = Array.from({ length: 256 }, (_, level) => rgbToHex({ r: level, g: level, b: level }));
const GRAY_LUMINANCES = GRAYS.map(relativeLuminance);

function grayKnobFits(track: number, on: number, ratio: number): boolean {
  return (
    luminanceContrast(track, on) >= ratio &&
    GRAY_LUMINANCES.some(
      (gray) => luminanceContrast(gray, track) >= ratio && luminanceContrast(gray, on) >= ratio,
    )
  );
}

function lowestContrast(input: SwitchColorInput): number {
  const colors = deriveSwitchColors(input);
  return Math.min(
    ...[colors.on, colors.off].flatMap(({ track, knob }) => [
      contrastRatio(knob, input.card),
      contrastRatio(knob, track),
      contrastRatio(track, input.card),
    ]),
  );
}

function hue({ r, g, b }: ReturnType<typeof hexToRgb>): number {
  return (Math.atan2(Math.sqrt(3) * (g - b), 2 * r - g - b) * 180) / Math.PI;
}

function chroma({ r, g, b }: ReturnType<typeof hexToRgb>): number {
  return Math.max(r, g, b) - Math.min(r, g, b);
}

describe('deriveSwitchColors', () => {
  it('reaches 3:1 between knob, track and card in both states for any colors', () => {
    fc.assert(
      fc.property(fc.record({ card, on: color, off: color, knob: color }), (input) => {
        expect(lowestContrast(input)).toBeGreaterThanOrEqual(LIMIT);
      }),
      RUNS,
    );
  }, 15_000);

  it('returns a track unchanged when a knob fits it and moves it when none does', () => {
    fc.assert(
      fc.property(card, color, color, (background, track, knob) => {
        const moved =
          deriveSwitchColors({ card: background, on: track, off: track, knob }).on.track !== track;
        const luminances = [relativeLuminance(track), relativeLuminance(background)] as const;
        if (grayKnobFits(...luminances, CLEARLY_ABOVE)) expect(moved).toBe(false);
        if (!grayKnobFits(...luminances, CLEARLY_BELOW)) expect(moved).toBe(true);
      }),
      RUNS,
    );
  }, 15_000);

  it('keeps the hue of a track that it moves', () => {
    fc.assert(
      fc.property(card, color, (background, on) => {
        const { track } = deriveSwitchColors({ card: background, on, off: on, knob: '#fff' }).on;
        const [before, after] = [hexToRgb(on), hexToRgb(track)];
        fc.pre(chroma(before) >= 48 && chroma(after) >= 48);
        const distance = Math.abs(hue(before) - hue(after));
        expect(Math.min(distance, 360 - distance)).toBeLessThanOrEqual(2);
      }),
      RUNS,
    );
  }, 15_000);

  it('gives a dark accent on a white card a lighter knob than a mid-tone accent', () => {
    const { on: dark, off: middle } = deriveSwitchColors({
      card: CARDS.light,
      on: '#1a237e',
      off: '#2e7d32',
      knob: '#ffffff',
    });

    expect([dark.track, middle.track]).toEqual(['#1a237e', '#2e7d32']);
    expect(relativeLuminance(dark.knob)).toBeGreaterThan(relativeLuminance(middle.knob));
  });

  it.each([
    { name: 'white', background: CARDS.light, inside: [0.07, 0.097] },
    { name: 'dark', background: CARDS.dark, inside: [0.31, 0.48] },
  ])('moves a track inside the gap of a $name card to its nearer edge', (gap) => {
    const [low = 0, high = 1] = gap.inside;
    const tracks = GRAYS.filter((gray) => {
      const luminance = relativeLuminance(gray);
      return luminance > low && luminance < high;
    });
    const derived = (track: string | undefined) =>
      relativeLuminance(
        deriveSwitchColors({
          card: gap.background,
          on: track ?? '',
          off: track ?? '',
          knob: '#ffffff',
        }).on.track,
      );

    expect(tracks.length).toBeGreaterThan(1);
    expect(derived(tracks[0])).toBeLessThanOrEqual(low);
    expect(derived(tracks.at(-1))).toBeGreaterThanOrEqual(high);
  });

  it('keeps every color when all of them fit', () => {
    expect(
      deriveSwitchColors({ card: '#111', on: '#2e7d32', off: '#6e6e73', knob: '#FFF' }),
    ).toEqual({
      on: { track: '#2e7d32', knob: '#ffffff' },
      off: { track: '#6e6e73', knob: '#ffffff' },
    });
  });

  it('refuses only a card on which no switch can reach the limit', () => {
    const input = (background: string) => ({
      card: background,
      on: '#0a84ff',
      off: '#8e8e93',
      knob: '#ffffff',
    });
    const allowsSwitch = (background: string, ratio: number) => {
      const on = relativeLuminance(background);
      return GRAY_LUMINANCES.some((track) => grayKnobFits(track, on, ratio));
    };
    const possible = GRAYS.filter((gray) => allowsSwitch(gray, CLEARLY_ABOVE));
    const impossible = GRAYS.filter((gray) => !allowsSwitch(gray, CLEARLY_BELOW));

    expect(possible.length).toBeGreaterThan(0);
    expect(impossible.length).toBeGreaterThan(0);
    for (const background of possible) {
      expect(lowestContrast(input(background))).toBeGreaterThanOrEqual(LIMIT);
    }
    for (const background of impossible) {
      expect(() => deriveSwitchColors(input(background))).toThrow(RangeError);
    }
  });
});
