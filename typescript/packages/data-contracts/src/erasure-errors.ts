import {
  isPersistenceIdentityMismatchError,
  isPersistenceRegistryDamagedError,
} from './identity-error.js';

interface BlockedOpening {
  readonly status: 'blocked';
  readonly reason: 'identity-mismatch' | 'registry-damaged' | 'initialization-failed';
  readonly error: Error;
}

interface BlockedErasure<TReason extends string, TSubject> {
  readonly status: 'blocked';
  readonly reason: TReason;
  readonly subject: TSubject;
  readonly error: Error;
}

export function missingEraseHook(): Error {
  return new Error('Active partition erasure requires a configured persistence erase hook.');
}

export function profileErasedError(): Error {
  return new Error('The server profile was erased; sign in again to continue.');
}

export function erasureFailure(cause: unknown): Error {
  return cause instanceof Error ? cause : new Error('Local profile erasure failed.');
}

function reasonOf(cause: unknown): BlockedOpening['reason'] {
  if (isPersistenceIdentityMismatchError(cause)) return 'identity-mismatch';
  return isPersistenceRegistryDamagedError(cause) ? 'registry-damaged' : 'initialization-failed';
}

export function openingFailure(cause: unknown): BlockedOpening {
  return {
    status: 'blocked',
    reason: reasonOf(cause),
    error: cause instanceof Error ? cause : new Error('Local data initialization failed.'),
  };
}

export function unfinishedErasureFailure(
  subject: string,
  cause: unknown,
): BlockedErasure<'unfinished-erasure-failed', string> {
  const error = erasureFailure(cause);
  return { status: 'blocked', reason: 'unfinished-erasure-failed', subject, error };
}

export function accountErasureFailure(
  subject: string | undefined,
  cause: unknown,
): BlockedErasure<'account-erasure-failed', string | undefined> {
  const error = erasureFailure(cause);
  return { status: 'blocked', reason: 'account-erasure-failed', subject, error };
}
