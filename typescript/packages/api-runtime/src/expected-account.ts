import { isRecord } from '@baukit/type-guards';

import { accountChangedError } from './account.js';
import { refusedAccount } from './token-account.js';

/** The account whose stored work a request carries. */
export interface ExpectedAccount {
  /** The value that `sessionSubject` must have. */
  readonly subject: string;
  /**
   * `sub` of the access tokens of this account, from `unverifiedTokenAccount`. The session can name one
   * account while the token already belongs to another, so the runtime compares both. `undefined` when the
   * tokens are opaque or the session is a cookie. Then only `subject` counts.
   */
  readonly tokenSubject: string | undefined;
}

/** Throws `account_changed` unless the session and the token that goes out belong to the account. */
export type AccountCheck = (outgoing?: Request) => void;

/** Reads the option from the init, or from the request `openapi-fetch` copied it onto. */
export function expectedAccountCheck(
  input: RequestInfo | URL,
  init: RequestInit | undefined,
  sessionSubject: (() => string | undefined) | undefined,
): AccountCheck {
  const expected = optionOf(init) ?? (typeof input === 'string' ? undefined : optionOf(input));
  if (expected === undefined) return () => undefined;
  const subject = isRecord(expected) ? expected['subject'] : undefined;
  const tokenSubject = isRecord(expected) ? expected['tokenSubject'] : undefined;
  return (outgoing) => {
    if (typeof subject !== 'string' || sessionSubject?.() !== subject) throw accountChangedError();
    if (outgoing === undefined || tokenSubject === undefined) return;
    if (refusedAccount(outgoing)?.subject !== tokenSubject) throw accountChangedError();
  };
}

function optionOf(source: object | undefined): unknown {
  return source !== undefined && 'expectedAccount' in source ? source.expectedAccount : undefined;
}
