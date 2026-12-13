import { CodedError, hasErrorCode } from '@baukit/type-guards';

import type { ClearSessionOptions, SignOutResult } from './native-oidc-types.js';

const ACCOUNT_CHANGED = 'account_changed';

/** The calls an account session makes. Every client of this package has them. */
export interface AccountSignInClient {
  session(): { readonly subject: string } | undefined;
  accessToken(options?: { readonly forceRefresh?: boolean }): Promise<string | undefined>;
  signOut(): Promise<SignOutResult>;
  clearSession(options?: ClearSessionOptions): Promise<void>;
}

/** The sign-in client as one account sees it. It works again when the same account signs back in. */
export interface AccountSession {
  readonly subject: string;
  /** Whether this account is the one that is signed in. */
  isCurrent(): boolean;
  /**
   * Returns a token of this account. Rejects with the code `account_changed` when it is not signed
   * in, also when that happens during a token refresh.
   */
  accessToken(options?: { readonly forceRefresh?: boolean }): Promise<string | undefined>;
  /** Signs this account out. Resolves to `undefined` when it was not signed in. */
  signOut(): Promise<SignOutResult | undefined>;
  /** Clears this account's session. Does nothing when it is not signed in. */
  clearSession(options?: ClearSessionOptions): Promise<void>;
}

/** Binds the sign-in client to `subject`, so late work of one account cannot reach the next one. */
export function createAccountSession(client: AccountSignInClient, subject: string): AccountSession {
  const isCurrent = (): boolean => client.session()?.subject === subject;
  const requireCurrent = (): void => {
    if (!isCurrent()) throw new CodedError(ACCOUNT_CHANGED);
  };
  return {
    subject,
    isCurrent,
    accessToken: async (options) => {
      requireCurrent();
      const token = await client.accessToken(options);
      requireCurrent();
      return token;
    },
    signOut: async () => (isCurrent() ? client.signOut() : undefined),
    clearSession: async (options) => {
      if (isCurrent()) await client.clearSession(options);
    },
  };
}

/** Whether a call failed because its account is no longer signed in. */
export function isAccountChanged(error: unknown): boolean {
  return hasErrorCode(error, ACCOUNT_CHANGED);
}
