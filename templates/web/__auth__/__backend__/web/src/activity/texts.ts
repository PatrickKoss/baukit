import { activityParts, type ActivityDoer, type ActivityEntry } from '@baukit/api-runtime/activity';
import { addCivilDays, civilToday } from '@baukit/localization-core';

import { fillText } from '../fill-text';
import { currentLocale, useLanguage, type Language } from '../localization/language';
import { ACTION_LABELS } from './action-labels';
import { activityCopy, type ActivityCopy } from './copy';

export interface ActivityTexts {
  readonly copy: ActivityCopy;
  readonly language: Language;
  readonly timeZone: string;
}

export function useActivityTexts(timeZone: string): ActivityTexts {
  const language = useLanguage();
  return { copy: activityCopy[language], language, timeZone };
}

/** The heading above the entries of a local day such as `2026-12-25`. */
export function dayText({ copy, timeZone }: ActivityTexts, date: string): string {
  const today = civilToday(timeZone);
  if (date === today) return copy.today;
  if (date === addCivilDays(today, -1)) return copy.yesterday;
  return new Intl.DateTimeFormat(currentLocale(), { dateStyle: 'full', timeZone: 'UTC' }).format(
    new Date(`${date}T12:00:00Z`),
  );
}

function doerText({ copy }: ActivityTexts, doer: ActivityDoer): string {
  if (!('name' in doer)) return copy.doer[doer.kind];
  return doer.name === undefined
    ? copy.unnamed[doer.kind]
    : fillText(copy.doer[doer.kind], { name: doer.name });
}

/** What happened, to what and how often, and when and by whom. */
export function entryText(
  texts: ActivityTexts,
  entry: ActivityEntry,
): { readonly what: string; readonly when: string } {
  const { copy, language, timeZone } = texts;
  const { action, answer, count, denied, doer, occurredAt, target } = activityParts(entry);
  const what = [
    ACTION_LABELS[action]?.[language] ?? copy.otherAction,
    ...(target === undefined ? [] : [fillText(copy.target, { name: target })]),
    ...(count === 1 ? [] : [fillText(copy.times, { count: String(count) })]),
    ...(denied && answer === undefined ? [copy.denied] : []),
    ...(answer === undefined ? [] : [copy.answer[answer]]),
  ];
  const time = new Intl.DateTimeFormat(currentLocale(), {
    hour: 'numeric',
    minute: '2-digit',
    timeZone,
  }).format(new Date(occurredAt));
  return {
    what: `${what.join(', ')}.`,
    when: fillText(copy.when, { time, doer: doerText(texts, doer) }),
  };
}
