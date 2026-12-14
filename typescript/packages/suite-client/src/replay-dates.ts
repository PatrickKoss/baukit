import { addCivilDays, civilToday, isCivilDate } from '@baukit/localization-core';

const DEFAULT_REPLAY_DAYS = 90;

/** The server compares replay days in UTC. */
function replayToday(): string {
  return civilToday('UTC');
}

/** Whether `date` is a civil day from `earliest`, a link's `replayEarliest`, to `today`. */
export function isSuiteReplayDate(date: string, earliest: string, today = replayToday()): boolean {
  return isCivilDate(date) && date >= earliest && date <= today;
}

/** Moves a civil day into the window from `earliest` to `today`. */
export function clampSuiteReplayDate(
  date: string,
  earliest: string,
  today = replayToday(),
): string {
  if (date > today) return today;
  return date < earliest ? earliest : date;
}

/** 90 days before `today`, or `earliest` when that is later. */
export function defaultSuiteReplayDate(earliest: string, today = replayToday()): string {
  return clampSuiteReplayDate(addCivilDays(today, -DEFAULT_REPLAY_DAYS), earliest, today);
}
