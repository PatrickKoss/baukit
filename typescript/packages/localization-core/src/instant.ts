import { isCivilDate } from './civil-date.js';

const INSTANT_PATTERN =
  /^(\d{4}-\d{2}-\d{2})(T(?:[01]\d|2[0-3]):[0-5]\d:[0-5]\d)(?:\.(\d+))?(Z|[+-](?:[01]\d|2[0-3]):[0-5]\d)$/;

interface Instant {
  readonly epochSeconds: number;
  readonly fraction: string;
}

function parseInstant(text: string): Instant {
  const [, date, time, fraction = '', offset] = INSTANT_PATTERN.exec(text) ?? [];
  if (date === undefined || time === undefined || offset === undefined || !isCivilDate(date)) {
    throw new RangeError(`Invalid RFC 3339 instant: ${text}`);
  }
  return { epochSeconds: Date.parse(`${date}${time}${offset}`) / 1_000, fraction };
}

/**
 * Orders two RFC 3339 timestamps by the instant they name, for `Array.prototype.sort`. Returns -1,
 * 0 or 1. Offsets and fractions of any length compare correctly, and two texts for the same instant
 * return 0. Throws `RangeError` for anything else, also for a date that does not exist.
 */
export function compareInstants(left: string, right: string): number {
  const a = parseInstant(left);
  const b = parseInstant(right);
  if (a.epochSeconds !== b.epochSeconds) return a.epochSeconds < b.epochSeconds ? -1 : 1;
  const digits = Math.max(a.fraction.length, b.fraction.length);
  const leftFraction = a.fraction.padEnd(digits, '0');
  const rightFraction = b.fraction.padEnd(digits, '0');
  if (leftFraction === rightFraction) return 0;
  return leftFraction < rightFraction ? -1 : 1;
}
