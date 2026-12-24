import {
  blendColors,
  chooseReadableForeground,
  contrastRatio,
  normalizeHexColor,
  relativeLuminance,
  type ThemeName,
} from './contrast.js';
import { luminanceContrast } from './luminance-contrast.js';

const BLACK = '#000000';
const WHITE = '#ffffff';
const TEXT_RATIO = 4.5;
const CONTROL_RATIO = 3;
const BLEND_STEPS = 100;

/** How much of the chosen color a tinted background holds when the product names no ratio. */
export const DEFAULT_ACCENT_TINT_RATIO = 0.14;

export interface AccentInput {
  /** The color a person picked, as `#RGB` or `#RRGGBB`. */
  readonly color: string;
  readonly mode: ThemeName;
  /** Every opaque background that accent text or an accent control can sit on. */
  readonly surfaces: readonly string[];
  /** Share of the chosen color in a tinted background. */
  readonly tintRatio?: number;
}

export interface AccentRoles {
  /** The chosen color, unchanged. Use it as the background of a button. */
  readonly fill: string;
  /** Black or white, whichever reads on `fill`. */
  readonly onFill: string;
  /** For text and links. Reaches 4.5:1 on every surface and on its tint. */
  readonly text: string;
  /** For icons, borders and focus rings. Reaches 3:1 on every surface and on its tint. */
  readonly control: string;
}

export type AccentRole = 'onFill' | 'text' | 'control';

export interface AccentRoleViolation {
  readonly role: AccentRole;
  readonly background: string;
  readonly ratio: number;
  readonly minimumRatio: number;
}

export interface AccentPreset {
  readonly id: string;
  /** One color for both modes, or one per mode. */
  readonly color: string | Readonly<Record<ThemeName, string>>;
}

export interface AccentPresetViolation extends AccentRoleViolation {
  readonly preset: string;
  readonly mode: ThemeName;
}

/** The chosen color mixed over a surface, for selected rows and badges. */
export function accentTint(
  color: string,
  surface: string,
  tintRatio = DEFAULT_ACCENT_TINT_RATIO,
): string {
  return blendColors(color, surface, tintRatio);
}

function accentBackgrounds(fill: string, input: Omit<AccentInput, 'color' | 'mode'>): string[] {
  if (input.surfaces.length === 0) {
    throw new RangeError('Accent surfaces must contain at least one color.');
  }
  return input.surfaces.flatMap((surface) => [
    normalizeHexColor(surface),
    accentTint(fill, surface, input.tintRatio),
  ]);
}

function lowestRatio(color: string, backgroundLuminances: readonly number[]): number {
  const luminance = relativeLuminance(color);
  return Math.min(...backgroundLuminances.map((other) => luminanceContrast(luminance, other)));
}

function nearestReadable(
  fill: string,
  target: string,
  backgroundLuminances: readonly number[],
  minimumRatio: number,
): string | undefined {
  for (let step = 0; step <= BLEND_STEPS; step += 1) {
    const candidate = blendColors(target, fill, step / BLEND_STEPS);
    if (lowestRatio(candidate, backgroundLuminances) >= minimumRatio) return candidate;
  }
  return undefined;
}

function readableAccent(
  fill: string,
  mode: ThemeName,
  backgroundLuminances: readonly number[],
  minimumRatio: number,
): string {
  const [first, second] = mode === 'light' ? [BLACK, WHITE] : [WHITE, BLACK];
  return (
    nearestReadable(fill, first, backgroundLuminances, minimumRatio) ??
    nearestReadable(fill, second, backgroundLuminances, minimumRatio) ??
    (lowestRatio(first, backgroundLuminances) >= lowestRatio(second, backgroundLuminances)
      ? first
      : second)
  );
}

/**
 * Derives the colors an interface needs from one chosen color. `text` and `control` are the chosen
 * color mixed with as little black or white as the contrast limit needs, so the hue stays. When no
 * color can reach a limit on all surfaces at once, the role is the more readable of black and white,
 * and {@link checkAccentRoles} reports the pair.
 */
export function deriveAccentRoles(input: AccentInput): AccentRoles {
  const fill = normalizeHexColor(input.color);
  const backgroundLuminances = accentBackgrounds(fill, input).map(relativeLuminance);
  return {
    fill,
    onFill: chooseReadableForeground(fill, [WHITE, BLACK], TEXT_RATIO).foreground,
    text: readableAccent(fill, input.mode, backgroundLuminances, TEXT_RATIO),
    control: readableAccent(fill, input.mode, backgroundLuminances, CONTROL_RATIO),
  };
}

/** Returns every pair of accent roles and backgrounds below its contrast limit. */
export function checkAccentRoles(
  roles: AccentRoles,
  input: Omit<AccentInput, 'color' | 'mode'>,
): AccentRoleViolation[] {
  const backgrounds = accentBackgrounds(roles.fill, input);
  const pairs = [
    { role: 'onFill', background: normalizeHexColor(roles.fill), minimumRatio: TEXT_RATIO },
    ...backgrounds.flatMap(
      (background) =>
        [
          { role: 'text', background, minimumRatio: TEXT_RATIO },
          { role: 'control', background, minimumRatio: CONTROL_RATIO },
        ] as const,
    ),
  ] as const;
  return pairs
    .map((pair) => ({ ...pair, ratio: contrastRatio(roles[pair.role], pair.background) }))
    .filter(({ ratio, minimumRatio }) => ratio < minimumRatio);
}

/** Checks the colors a product offers on its light and dark surfaces and returns every failing pair. */
export function checkAccentPresets(input: {
  readonly presets: readonly AccentPreset[];
  readonly surfaces: Readonly<Record<ThemeName, readonly string[]>>;
  readonly tintRatio?: number;
}): AccentPresetViolation[] {
  return input.presets.flatMap(({ id, color }) =>
    (['light', 'dark'] as const).flatMap((mode) => {
      const background = {
        surfaces: input.surfaces[mode],
        ...(input.tintRatio === undefined ? {} : { tintRatio: input.tintRatio }),
      };
      const roles = deriveAccentRoles({
        color: typeof color === 'string' ? color : color[mode],
        mode,
        ...background,
      });
      return checkAccentRoles(roles, background).map((violation) => ({
        preset: id,
        mode,
        ...violation,
      }));
    }),
  );
}
