import {
  isPersistenceIdentityMismatchError,
  isPersistenceRegistryDamagedError,
} from './identity-error.js';

interface BlockedOpening {
  readonly status: 'blocked';
  readonly reason: 'identity-mismatch' | 'registry-damaged' | 'initialization-failed';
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
