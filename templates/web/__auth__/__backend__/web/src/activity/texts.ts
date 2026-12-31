import {
  activityParts,
  archiveRequestState,
  type ActivityDoer,
  type ActivityEntry,
  type ArchiveRequest,
  type ArchiveRequestFailure,
} from '@baukit/api-runtime/activity';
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

function momentText({ timeZone }: ActivityTexts, moment: number): string {
  return new Intl.DateTimeFormat(currentLocale(), {
    dateStyle: 'long',
    timeStyle: 'short',
    timeZone,
  }).format(moment);
}

/** The first and the last day of a request. The server names the first moment after it. */
export function archivePeriodText(
  { copy, timeZone }: ActivityTexts,
  request: ArchiveRequest,
): string {
  const day = new Intl.DateTimeFormat(currentLocale(), { dateStyle: 'long', timeZone });
  return fillText(copy.archive.period, {
    from: day.format(Date.parse(request.from)),
    to: day.format(Date.parse(request.to) - 1),
  });
}

export function archiveStateText(texts: ActivityTexts, request: ArchiveRequest): string {
  const { state } = texts.copy.archive;
  const known = archiveRequestState(request);
  if (known !== 'ready') return state[known];
  const { expiresAt } = request;
  return expiresAt === undefined
    ? state.other
    : fillText(state.ready, { time: momentText(texts, Date.parse(expiresAt)) });
}

export function archiveFailureText(texts: ActivityTexts, failure: ArchiveRequestFailure): string {
  const { archive, failure: general } = texts.copy;
  if (failure.code === 'limit') {
    return failure.retryAt === undefined
      ? archive.failure.limit_unknown
      : fillText(archive.failure.limit, { time: momentText(texts, failure.retryAt) });
  }
  if (failure.code === 'later') {
    return fillText(archive.failure.later, { time: momentText(texts, failure.retryAt) });
  }
  return { ...general, ...archive.failure }[failure.code];
}
