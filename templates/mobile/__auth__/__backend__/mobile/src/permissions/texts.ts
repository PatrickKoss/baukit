import type { PendingActionFailure } from '@baukit/api-runtime/pending-actions';
import {
  credentialState,
  limitFields,
  MAX_DAILY_LIMIT,
  nextLimitReset,
  type AgentGrant,
  type ApiToken,
  type Permission,
  type PermissionFailure,
} from '@baukit/api-runtime/permissions';
import { useTranslation } from 'react-i18next';

import { supportedLocales } from '../localization/i18n';
import { permissionLabel } from './permission-labels';
import { QUESTION_LABELS } from './question-labels';

/** A failed change. `token_may_exist`: a token was perhaps made, and nobody saw its secret. */
export type SectionFailure =
  PermissionFailure | PendingActionFailure | { readonly code: 'token_may_exist' };

type Values = Readonly<Record<string, string | number>>;

export interface Texts {
  /** A text of `copy.ts`. */
  readonly t: (key: string, values?: Values) => string;
  readonly label: (scope: string) => string;
  /** Hermes has no `Intl.ListFormat`, so the permissions stand between commas. */
  readonly list: (scopes: readonly string[]) => string;
  readonly day: (time: string) => string;
  /** Day and time of day in the time zone of the device. */
  readonly time: (time: string) => string;
  /** What a pending action of this kind does, if this version knows it. */
  readonly question: (kind: string) => string | undefined;
  /** The local time at which the daily counts start again. */
  readonly resetTime: (resetAt?: number) => string;
  /** The values that a daily limit may have, for a text. */
  readonly limitRange: Readonly<Record<'min' | 'max', string>>;
  /** What a token or grant may do at most on one day, and when the day ends if there is a limit. */
  readonly limits: (
    known: readonly Permission[] | undefined,
    credential: ApiToken | AgentGrant,
  ) => readonly string[];
  /** Which permissions wait for the user before each use. Empty when none does. */
  readonly asksFirst: (credential: ApiToken | AgentGrant) => readonly string[];
  readonly state: (credential: ApiToken | AgentGrant) => string;
  readonly failure: (failure: SectionFailure) => string;
}

export function useTexts(): Texts {
  const { t: translate, i18n } = useTranslation('permissions');
  const language = supportedLocales.find((locale) => locale === i18n.resolvedLanguage) ?? 'en';
  const t: Texts['t'] = (key, values = {}) => translate(key, values);
  const label: Texts['label'] = (scope) => permissionLabel(language, scope);
  const list: Texts['list'] = (scopes) => scopes.map(label).join(', ');
  const day: Texts['day'] = (time) =>
    new Intl.DateTimeFormat(language, { day: 'numeric', month: 'short', year: 'numeric' }).format(
      new Date(time),
    );
  const time: Texts['time'] = (at) =>
    new Intl.DateTimeFormat(language, {
      day: 'numeric',
      month: 'short',
      hour: 'numeric',
      minute: '2-digit',
    }).format(new Date(at));
  const question: Texts['question'] = (kind) => QUESTION_LABELS[kind]?.[language];
  const number = (value: number): string => new Intl.NumberFormat(language).format(value);
  const resetTime: Texts['resetTime'] = (resetAt = nextLimitReset()) =>
    new Intl.DateTimeFormat(language, { hour: 'numeric', minute: '2-digit' }).format(resetAt);
  return {
    t,
    label,
    list,
    day,
    time,
    question,
    resetTime,
    limitRange: { min: number(1), max: number(MAX_DAILY_LIMIT) },
    limits: (known, credential) => {
      const fields = limitFields(known ?? [], credential);
      const lines = fields.map((field) => {
        const limit = credential[field];
        return limit === undefined
          ? t(`limits.none.${field}`)
          : t(`limits.set.${field}`, { limit: number(limit) });
      });
      return fields.some((field) => credential[field] !== undefined)
        ? [...lines, t('limits.reset', { time: resetTime() })]
        : lines;
    },
    asksFirst: ({ askFirst = [] }) =>
      askFirst.length === 0 ? [] : [t('askFirst.set', { permissions: list(askFirst) })],
    state: (credential) => {
      const state = credentialState(credential);
      const end = state === 'revoked' ? credential.revokedAt : undefined;
      return t(`state.${state}`, { date: day(end ?? credential.expiresAt) });
    },
    failure: (failure) => {
      const key = `failure.${failure.code}`;
      if (failure.code === 'unknown_permission') {
        return t(key, { permissions: list(failure.permissions) });
      }
      return failure.code === 'daily_limit_reached'
        ? t(key, { time: resetTime(failure.resetAt) })
        : t(key);
    },
  };
}
