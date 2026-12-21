import { CodedError } from '@baukit/type-guards';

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
