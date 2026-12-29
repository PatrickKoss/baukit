import {
  activityParts,
  type ActivityDoer,
  type ActivityEntry,
  type ActivityFailure,
} from '@baukit/api-runtime/activity';
import { addCivilDays, civilToday } from '@baukit/localization-core';
import { useTranslation } from 'react-i18next';

import { supportedLocales, type SupportedLocale } from '../localization/i18n';
import { ACTION_LABELS } from './action-labels';

type Values = Readonly<Record<string, string | number>>;

export interface ActivityTexts {
  readonly language: SupportedLocale;
  /** A text of `copy.ts`. */
  readonly t: (key: string, values?: Values) => string;
  /** The heading above the entries of a local day such as `2026-12-25`. */
  readonly day: (date: string) => string;
  /** What happened, to what and how often, and when and by whom. */
  readonly entry: (entry: ActivityEntry) => { readonly what: string; readonly when: string };
  readonly failure: (failure: ActivityFailure) => string;
}

export function useActivityTexts(timeZone: string): ActivityTexts {
  const { t: translate, i18n } = useTranslation('activity');
  const language = supportedLocales.find((locale) => locale === i18n.resolvedLanguage) ?? 'en';
  const t: ActivityTexts['t'] = (key, values = {}) => translate(key, values);
  const clock = new Intl.DateTimeFormat(language, {
    hour: 'numeric',
    minute: '2-digit',
    timeZone,
  });
  const today = civilToday(timeZone);

  const doer = (by: ActivityDoer): string => {
    if (!('name' in by)) return t(`doer.${by.kind}`);
    return by.name === undefined
      ? t(`unnamed.${by.kind}`)
      : t(`doer.${by.kind}`, { name: by.name });
  };

  return {
    language,
    t,
    day: (date) => {
      if (date === today) return t('today');
      if (date === addCivilDays(today, -1)) return t('yesterday');
      return new Intl.DateTimeFormat(language, { dateStyle: 'full', timeZone: 'UTC' }).format(
        new Date(`${date}T12:00:00Z`),
      );
    },
    entry: (entry) => {
      const parts = activityParts(entry);
      const what = [
        ACTION_LABELS[parts.action]?.[language] ?? t('otherAction'),
        ...(parts.target === undefined ? [] : [t('target', { name: parts.target })]),
        ...(parts.count === 1 ? [] : [t('times', { count: parts.count })]),
        ...(parts.denied && parts.answer === undefined ? [t('denied')] : []),
        ...(parts.answer === undefined ? [] : [t(`answer.${parts.answer}`)]),
      ];
      const time = clock.format(new Date(parts.occurredAt));
      return { what: `${what.join(', ')}.`, when: t('when', { time, doer: doer(parts.doer) }) };
    },
    failure: ({ code }) => t(`failure.${code}`),
  };
}
