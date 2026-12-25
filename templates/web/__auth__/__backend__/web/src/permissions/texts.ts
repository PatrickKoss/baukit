import {
  credentialState,
  type AgentGrant,
  type ApiToken,
  type PermissionFailure,
} from '@baukit/api-runtime/permissions';

import { fillText } from '../fill-text';
import { currentLocale, useLanguage, type Language } from '../localization/language';
import { permissionsCopy, type PermissionsCopy } from './copy';
import { permissionLabel } from './permission-labels';

/** A failed change. `token_may_exist`: a token was perhaps made, and nobody saw its secret. */
export type SectionFailure = PermissionFailure | { readonly code: 'token_may_exist' };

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

export function permissionList({ language }: Texts, scopes: readonly string[]): string {
  return new Intl.ListFormat(language).format(
    scopes.map((scope) => permissionLabel(language, scope)),
  );
}

export function stateText({ copy }: Texts, credential: ApiToken | AgentGrant): string {
  const state = credentialState(credential);
  const time = state === 'revoked' ? credential.revokedAt : credential.expiresAt;
  return fillText(copy.state[state], { date: formatDay(time ?? credential.expiresAt) });
}

export function failureText(texts: Texts, failure: SectionFailure): string {
  const text = texts.copy.failure[failure.code];
  return failure.code === 'unknown_permission'
    ? fillText(text, { permissions: permissionList(texts, failure.permissions) })
    : text;
}
