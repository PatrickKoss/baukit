import { CodedError } from '@baukit/type-guards';

import { decodeUnverifiedJwtPayload } from './unverified-display-identity.js';

const ACCOUNT_CHANGED = 'account_changed';

/** Another account is signed in than the one the request started for. The caller loads its data again. */
export type AccountChangedError = CodedError<typeof ACCOUNT_CHANGED>;

function accountChangedError(cause?: unknown): AccountChangedError {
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

/** The account a request started for. An unset subject is unknown, not another account. */
export class RequestAccount {
  /** Subject of the session when the request started. */
  readonly subject: string | undefined;
  readonly #currentSubject: (() => string | undefined) | undefined;

  constructor(currentSubject: (() => string | undefined) | undefined) {
    this.#currentSubject = currentSubject;
    this.subject = currentSubject?.();
  }

  /** Whether the subject is what it was at the start, so a 401 is about the current session. */
  isUnchanged(): boolean {
    return this.#currentSubject === undefined || this.#currentSubject() === this.subject;
  }

  /** Throws `account_changed` when another account is signed in. */
  requireSame(cause?: unknown): void {
    const current = this.#currentSubject?.();
    if (this.subject !== undefined && current !== undefined && current !== this.subject) {
      throw accountChangedError(cause);
    }
  }

  /**
   * Throws unless a replay with `token` belongs to the account of the refused request. Two tokens
   * that name accounts decide, because a subject can lag behind its token. When one names none, both
   * subjects must be set, otherwise the 401 stays.
   */
  requireSameForReplay(token: string | null, refused: RefusedRequest): void {
    this.requireSame(refused.error);
    if (this.#currentSubject === undefined) return;
    const before = unverifiedAccount(refused.authorization?.replace(/^Bearer /u, ''));
    const after = unverifiedAccount(token);
    if (before !== undefined && after !== undefined) {
      if (before !== after) throw accountChangedError(refused.error);
      return;
    }
    if (this.subject === undefined || this.#currentSubject() === undefined) throw refused.error;
  }
}

function unverifiedAccount(token: string | null | undefined): string | undefined {
  if (token === null || token === undefined) return undefined;
  const subject = decodeUnverifiedJwtPayload(token)?.['sub'];
  return typeof subject === 'string' && subject !== '' ? subject : undefined;
}
