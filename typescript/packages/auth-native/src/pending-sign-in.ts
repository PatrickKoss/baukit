import { authorizationFailureReason } from '@baukit/api-runtime/authorization-failure';
import { OidcError } from '@baukit/api-runtime/oidc-error';
import { ignoreFailure } from '@baukit/async';
import { isRecord, parseJson } from '@baukit/type-guards';

import type {
  AuthorizationResult,
  NativeOidcEnvironment,
  StartedAuthorization,
} from './native-oidc-types.js';

/** How long a new process may finish the sign-in of an earlier one. */
export const PENDING_SIGN_IN_LIFETIME_MS = 10 * 60 * 1000;

interface StoredSignIn extends StartedAuthorization {
  readonly startedAt: number;
}

/**
 * Keeps the state and the verifier of the open sign-in page, so that the next process can finish the
 * sign-in when the system ends the app. Does nothing without `startLink`.
 */
export class PendingSignIn {
  public constructor(
    private readonly environment: Pick<NativeOidcEnvironment, 'now' | 'startLink' | 'storage'>,
    private readonly key: string,
    private readonly redirectUri: string,
  ) {}

  /** Never rejects. Without the stored entry only a sign-in that the system interrupts fails. */
  public async remember({ state, codeVerifier }: StartedAuthorization): Promise<void> {
    if (this.environment.startLink === undefined) return;
    const stored: StoredSignIn = { state, codeVerifier, startedAt: this.environment.now() };
    await ignoreFailure(
      this.environment.storage.set(this.key, JSON.stringify(stored)),
      'the sign-in still works while this process lives',
    );
  }

  /** Never rejects. An entry that stays ends with its lifetime. */
  public async forget(): Promise<void> {
    if (this.environment.startLink === undefined) return;
    await ignoreFailure(
      this.environment.storage.delete(this.key),
      'the entry is useless without its code and ends with its lifetime',
    );
  }

  /**
   * The provider's answer in the link that started this process, once. A link with another state is
   * not an answer: it changes nothing, so another app cannot stop the sign-in either.
   */
  public async takeAnswer(): Promise<AuthorizationResult | undefined> {
    const { now, startLink, storage } = this.environment;
    if (startLink === undefined) return undefined;
    const raw = await ignoreFailure(storage.get(this.key), 'without the entry the person signs in');
    if (raw === null || raw === undefined) return undefined;
    const pending = parseJson(raw, isStoredSignIn);
    const age = pending === undefined ? Infinity : now() - pending.startedAt;
    const isInTime = age >= 0 && age <= PENDING_SIGN_IN_LIFETIME_MS;
    const answer = answerOf(startLink(), this.redirectUri);
    if (pending === undefined || answer?.get('state') !== pending.state) {
      if (!isInTime) await this.forget();
      return undefined;
    }
    try {
      await storage.delete(this.key);
    } catch {
      throw new OidcError('storage_failed');
    }
    return isInTime ? toResult(answer, pending) : { type: 'error' };
  }
}

function toResult(answer: URLSearchParams, pending: StoredSignIn): AuthorizationResult {
  const error = answer.get('error');
  if (error !== null) {
    const description = answer.get('error_description') ?? undefined;
    return { type: 'error', reason: authorizationFailureReason(error, description) };
  }
  return {
    type: 'success',
    code: answer.get('code') ?? '',
    state: pending.state,
    expectedState: pending.state,
    codeVerifier: pending.codeVerifier,
  };
}

function answerOf(link: string | null, redirectUri: string): URLSearchParams | undefined {
  if (link === null || address(link) !== address(redirectUri)) return undefined;
  const [beforeFragment = ''] = link.split('#', 1);
  return new URLSearchParams(beforeFragment.split('?').slice(1).join('?'));
}

function address(link: string): string {
  const [withoutQuery = ''] = link.split(/[?#]/u, 1);
  return withoutQuery.replace(/\/$/u, '');
}

function isStoredSignIn(value: unknown): value is StoredSignIn {
  return (
    isRecord(value) &&
    typeof value['state'] === 'string' &&
    value['state'].length > 0 &&
    typeof value['codeVerifier'] === 'string' &&
    value['codeVerifier'].length > 0 &&
    typeof value['startedAt'] === 'number'
  );
}
