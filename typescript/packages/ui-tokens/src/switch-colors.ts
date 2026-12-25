import { blendColors, normalizeHexColor, relativeLuminance } from './contrast.js';
import { luminanceContrast } from './luminance-contrast.js';

const BLACK = '#000000';
const WHITE = '#ffffff';
const SWITCH_RATIO = 3;
const BLEND_STEPS = 255;

export interface SwitchColorInput {
  /** The opaque background that the switch sits on. */
  readonly card: string;
  /** The track you want while the switch is on, for example the accent color. */
  readonly on: string;
  /** The track you want while the switch is off. */
  readonly off: string;
  /** The knob you want in both states. */
  readonly knob: string;
}

export interface SwitchStateColors {
  readonly track: string;
  readonly knob: string;
}

export interface SwitchColors {
  readonly on: SwitchStateColors;
  readonly off: SwitchStateColors;
}

interface Candidate {
  readonly color: string;
  readonly luminance: number;
}

function reaches(first: Candidate, second: Candidate): boolean {
  return luminanceContrast(first.luminance, second.luminance) >= SWITCH_RATIO;
}

function candidate(color: string): Candidate {
  return { color, luminance: relativeLuminance(color) };
}

function nearestFirst(preferred: string, card: Candidate): Candidate[] {
  const start = candidate(normalizeHexColor(preferred));
  const mixed = [BLACK, WHITE].flatMap((target) =>
    Array.from({ length: BLEND_STEPS }, (_, step) =>
      candidate(blendColors(target, start.color, (step + 1) / BLEND_STEPS)),
    ),
  );
  return [start, ...mixed]
    .filter((color) => reaches(color, card))
    .map((color) => ({ ...color, change: luminanceContrast(start.luminance, color.luminance) }))
    .sort((first, second) => first.change - second.change);
}

function stateColors(
  card: Candidate,
  track: string,
  knobs: readonly Candidate[],
): SwitchStateColors {
  for (const possible of nearestFirst(track, card)) {
    const knob = knobs.find((color) => reaches(color, possible));
    if (knob !== undefined) return { track: possible.color, knob: knob.color };
  }
  throw new RangeError(
    `No switch reaches ${String(SWITCH_RATIO)}:1 on the card ${card.color}; use a lighter or darker card.`,
  );
}

/**
 * Derives the colors of a switch whose knob is wider than its track, as on Android, where the knob
 * also lies on the card. In each state the knob reaches 3:1 on the track and on the card, and the
 * track reaches 3:1 on the card. A color that fits comes back unchanged. Any other is mixed with as
 * little black or white as the limits need, so the hue stays. The knob can differ between the states.
 *
 * @throws RangeError when no pair of colors reaches the limits on the card. That happens for cards
 * with a luminance between 0.067 and 0.10 or between 0.30 and 0.40.
 */
export function deriveSwitchColors(input: SwitchColorInput): SwitchColors {
  const card = candidate(normalizeHexColor(input.card));
  const knobs = nearestFirst(input.knob, card);
  return { on: stateColors(card, input.on, knobs), off: stateColors(card, input.off, knobs) };
}
