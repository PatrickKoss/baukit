import { CodedError } from '@baukit/type-guards';

import { checkBodyReads } from './account-response.js';
import type { TokenProvider } from './index.js';
import { decodeUnverifiedJwtPayload } from './unverified-display-identity.js';

const ACCOUNT_CHANGED = 'account_changed';

/** Another account is signed in than the one the request started for. The caller loads its data again. */
export type AccountChangedError = CodedError<typeof ACCOUNT_CHANGED>;

export function accountChangedError(cause?: unknown): AccountChangedError {
  return new CodedError(ACCOUNT_CHANGED, { cause });
}

/** Whether `error` says that the account changed while the request ran. */
export function isAccountChangedError(error: unknown): error is AccountChangedError {
  return error instanceof CodedError && error.code === ACCOUNT_CHANGED;
}

/** The 401 that a replay answers, with the `Authorization` header the server refused. */
export interface RefusedRequest {
  readonly authorization: string | null;
  readonly error: Error;
}

/** Whether two sessions belong to one account. `same` also covers a device without a session. */
export type SessionMatch = 'same' | 'other' | 'unknown';

/** What the check after a 401 found out about the current session. */
export interface RefusedSession {
  readonly match: SessionMatch;
  /** A token of the same account that replaced the refused one, so no refresh is needed. */
  readonly renewedToken?: string;
}

/** The account a request started for. An unset subject is unknown, not another account. */
export class RequestAccount {
  /** Subject of the session when the request started. */
  readonly subject: string | undefined;
  readonly #currentSubject: (() => string | undefined) | undefined;

  constructor(currentSubject: (() => string | undefined) | undefined) {
    this.#currentSubject = currentSubject;
    this.subject = currentSubject?.();
  }

  /** Whether the subject is what it was at the start. */
  isUnchanged(): boolean {
    return this.#currentSubject === undefined || this.#currentSubject() === this.subject;
  }

  /**
   * Whether a refusal of `authorization` can only be about the profile that is current now. With an
   * unset subject at the start only the refused token itself tells, because other accounts can have
   * been confirmed and signed out since then. A request without a token, as with a session
   * cookie, counts while there still is none.
   */
  async isRefusalOfCurrentProfile(
    authorization: string | null,
    tokenProvider: TokenProvider | undefined,
  ): Promise<boolean> {
    if (this.#currentSubject === undefined) return false;
    if (!this.isUnchanged()) return false;
    const token = await currentToken(tokenProvider);
    if (this.#hasNewSubject()) return false;
    if (this.subject !== undefined) return this.#match(authorization, token) === 'same';
    if (token === undefined) return false;
    return authorization === (token === null ? null : bearer(token));
  }

  /** Throws `account_changed` when another account is signed in. */
  requireSame(cause?: unknown): void {
    const current = this.#currentSubject?.();
    if (this.subject !== undefined && current !== undefined && current !== this.subject) {
      throw accountChangedError(cause);
    }
  }

  /**
   * Hands an answer to the caller. Throws `account_changed` when another account is signed in, and so do
   * the readers of its body later.
   */
  release(response: Response): Response {
    this.requireSame();
    if (this.subject === undefined) return response;
    return checkBodyReads(response, () => {
      this.requireSame();
    });
  }

  /**
   * Compares the session that got a 401 with the one that `tokenProvider` answers for now. Without a
   * `sessionSubject` option they always count as the same.
   */
  async refusedSession(
    authorization: string | null,
    tokenProvider: TokenProvider | undefined,
  ): Promise<RefusedSession> {
    if (this.#currentSubject === undefined) return { match: 'same' };
    const token = await currentToken(tokenProvider);
    const match = this.#match(authorization, token);
    if (match !== 'same' || typeof token !== 'string') return { match };
    const isRenewed = authorization !== null && namesSameAccount(authorization, bearer(token));
    return isRenewed ? { match, renewedToken: token } : { match };
  }

  /**
   * Whether the session of a refused request is gone, because nobody or another account is signed in. A
   * token that cannot be read says nothing.
   */
  async hasEnded(
    authorization: string | null,
    tokenProvider: TokenProvider | undefined,
  ): Promise<boolean> {
    const token = await currentToken(tokenProvider);
    if (token === undefined) return false;
    if (token === null) return authorization !== null;
    return this.#currentSubject !== undefined && this.#match(authorization, token) === 'other';
  }

  /**
   * Throws unless a replay with `token` belongs to the account of the refused request. Without a new
   * token both subjects must be set, otherwise the 401 stays.
   */
  requireSameForReplay(token: string | null, refused: RefusedRequest): void {
    this.requireSame(refused.error);
    if (this.#currentSubject === undefined) return;
    const match =
      token === null ? this.#matchBySubject() : this.#match(refused.authorization, token);
    if (match === 'other') throw accountChangedError(refused.error);
    if (match === 'unknown') throw refused.error;
  }

  /** One sign-in can get a new profile, so a set subject counts even when the token stays the same. */
  #hasNewSubject(): boolean {
    const current = this.#currentSubject?.();
    return current !== undefined && current !== this.subject;
  }

  /** Two tokens that name accounts decide, because a subject can lag behind its token. */
  #match(authorization: string | null, token: string | null | undefined): SessionMatch {
    if (token === null) return 'same';
    if (token === undefined) return this.#matchBySubject();
    if (authorization === null) return 'unknown';
    if (authorization === bearer(token)) return 'same';
    const before = unverifiedAccount(authorization);
    const after = unverifiedAccount(bearer(token));
    if (before === undefined || after === undefined) return this.#matchBySubject();
    return before === after ? 'same' : 'other';
  }

  #matchBySubject(): SessionMatch {
    return this.subject !== undefined && this.#currentSubject?.() === this.subject
      ? 'same'
      : 'unknown';
  }
}

/**
 * The token of the current session, `null` when nobody is signed in, or `undefined` when it cannot be
 * read. A provider also answers `null` once when the account changes during the call, so `null` counts
 * only when it comes twice.
 */
async function currentToken(
  tokenProvider: TokenProvider | undefined,
): Promise<string | null | undefined> {
  try {
    return (await tokenProvider?.()) ?? (await tokenProvider?.());
  } catch {
    return undefined;
  }
}

export function bearer(token: string): string {
  return `Bearer ${token}`;
}

function namesSameAccount(refused: string, current: string): boolean {
  const account = unverifiedAccount(refused);
  return refused !== current && account !== undefined && account === unverifiedAccount(current);
}

function unverifiedAccount(authorization: string): string | undefined {
  const subject = decodeUnverifiedJwtPayload(authorization.replace(/^Bearer /u, ''))?.['sub'];
  return typeof subject === 'string' && subject !== '' ? subject : undefined;
}
