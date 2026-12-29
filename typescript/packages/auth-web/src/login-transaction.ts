import { isRecord, isString, parseJson } from '@baukit/type-guards';

import type { LoginOptions } from './login-options.js';
import { isReturnKey } from './return-page.js';

/** What a tab remembers between the redirect to the provider and its answer. */
export interface LoginTransaction {
  readonly state: string;
  readonly verifier: string;
  readonly startedAt: number;
  /** What the person asked for, so the same sign-in can start again. */
  readonly options: LoginOptions;
  /** Whether the provider had to answer without showing a page. */
  readonly isSilent: boolean;
  /** Whether it only asks if the browser is signed in at the provider, ahead of a registration. */
  readonly isQuestion: boolean;
}

/** Drops everything that a tab may not store, such as the page of a caller that mixed up its options. */
export function readLoginOptions(value: unknown): LoginOptions {
  if (!isRecord(value)) return {};
  const { entry, freshLogin, returnKey, stateDecoration } = value;
  return {
    ...(entry === 'register' ? { entry } : {}),
    ...(freshLogin === true ? { freshLogin } : {}),
    ...(Array.isArray(stateDecoration) && stateDecoration.every(isString)
      ? { stateDecoration }
      : {}),
    ...(isReturnKey(returnKey) ? { returnKey } : {}),
  };
}

export function readTransaction(raw: string | null): LoginTransaction | undefined {
  const value = parseJson(raw, isRecord);
  if (value === undefined) return undefined;
  const { state, verifier, startedAt } = value;
  if (!isString(state) || state.length === 0) return undefined;
  if (!isString(verifier) || verifier.length === 0) return undefined;
  if (typeof startedAt !== 'number') return undefined;
  return {
    state,
    verifier,
    startedAt,
    options: readLoginOptions(value['options']),
    isSilent: value['isSilent'] === true,
    isQuestion: value['isQuestion'] === true,
  };
}
