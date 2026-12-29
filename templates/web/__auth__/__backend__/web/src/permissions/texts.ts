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

import { fillText } from '../fill-text';
import { currentLocale, useLanguage, type Language } from '../localization/language';
import { permissionsCopy, type PermissionsCopy } from './copy';
import { permissionLabel } from './permission-labels';

/** A failed change. `token_may_exist`: a token was perhaps made, and nobody saw its secret. */
export type SectionFailure =
  PermissionFailure | PendingActionFailure | { readonly code: 'token_may_exist' };

export interface Texts {
  readonly copy: PermissionsCopy;
  readonly language: Language;
}

export function useTexts(): Texts {
  const language = useLanguage();
  return { copy: permissionsCopy[language], language };
}

export function formatDay(time: string): string {
  return new Intl.DateTimeFormat(currentLocale(), { dateStyle: 'medium' }).format(new Date(time));
}

/** Day and time of day in the time zone of the device. */
export function formatTime(time: string): string {
  return new Intl.DateTimeFormat(currentLocale(), {
    dateStyle: 'medium',
    timeStyle: 'short',
  }).format(new Date(time));
}

const formatNumber = (value: number): string =>
  new Intl.NumberFormat(currentLocale()).format(value);

/** The local time at which the daily counts start again. */
export function formatResetTime(resetAt: number = nextLimitReset()): string {
  return new Intl.DateTimeFormat(currentLocale(), { timeStyle: 'short' }).format(resetAt);
}

/** The values that a daily limit may have, for a text. */
export function limitRange(): { readonly min: string; readonly max: string } {
  return { min: formatNumber(1), max: formatNumber(MAX_DAILY_LIMIT) };
}

/** What a token or grant may do at most on one day, and when the day ends if there is a limit. */
export function limitLines(
  { copy: { limits } }: Texts,
  known: readonly Permission[] | undefined,
  credential: ApiToken | AgentGrant,
): readonly string[] {
  const fields = limitFields(known ?? [], credential);
  const lines = fields.map((field) => {
    const limit = credential[field];
    return limit === undefined
      ? limits.none[field]
      : fillText(limits.set[field], { limit: formatNumber(limit) });
  });
  return fields.some((field) => credential[field] !== undefined)
    ? [...lines, fillText(limits.reset, { time: formatResetTime() })]
    : lines;
}

export function permissionList({ language }: Texts, scopes: readonly string[]): string {
  return new Intl.ListFormat(language).format(
    scopes.map((scope) => permissionLabel(language, scope)),
  );
}

/** Which permissions wait for the user before each use. Empty when none does. */
export function askFirstLines(
  texts: Texts,
  { askFirst = [] }: ApiToken | AgentGrant,
): readonly string[] {
  if (askFirst.length === 0) return [];
  const permissions = permissionList(texts, askFirst);
  return [fillText(texts.copy.askFirst.set, { permissions })];
}

export function stateText({ copy }: Texts, credential: ApiToken | AgentGrant): string {
  const state = credentialState(credential);
  const time = state === 'revoked' ? credential.revokedAt : credential.expiresAt;
  return fillText(copy.state[state], { date: formatDay(time ?? credential.expiresAt) });
}

export function failureText(texts: Texts, failure: SectionFailure): string {
  const text = texts.copy.failure[failure.code];
  if (failure.code === 'unknown_permission') {
    return fillText(text, { permissions: permissionList(texts, failure.permissions) });
  }
  return failure.code === 'daily_limit_reached'
    ? fillText(text, { time: formatResetTime(failure.resetAt) })
    : text;
}
