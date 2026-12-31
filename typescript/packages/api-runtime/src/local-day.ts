import { resolveZonedLocalTime } from '@baukit/localization-core';

/** The first moment of a local day such as `2026-12-25`, in epoch milliseconds. */
export function startOfDay(civilDate: string, timeZone: string): number {
  const start = resolveZonedLocalTime({
    civilDate,
    civilTime: '00:00',
    timeZone,
    gap: 'shiftForward',
    fold: 'earlier',
  });
  if (!start.ok) throw new RangeError(`${civilDate} has no start: ${start.code}`);
  return start.epochMilliseconds;
}
