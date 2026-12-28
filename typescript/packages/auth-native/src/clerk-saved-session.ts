import {
  unverifiedSignInSessionFromJwt,
  unverifiedTokenAccount,
  withoutTokenCredential,
} from '@baukit/api-runtime';
import { ignoreFailure } from '@baukit/async';

import type { OidcSession, SecureStoragePort } from './native-oidc-types.js';
import { OidcError } from '@baukit/api-runtime/oidc-error';
import { serialStorage } from './serial-storage.js';
import { tokenTiming } from './workos.js';

const MILLISECONDS = 1_000;

export interface ClerkSavedSessionOptions {
  /** The secure storage of the device. */
  readonly storage: SecureStoragePort;
  readonly storageKey: string;
}

/** Remembers which account was signed in, never a token that a server accepts. */
export class ClerkSavedSession {
  private readonly storage: SecureStoragePort;
  private readonly key: string;
  private savedAccount: string | undefined;

  public constructor({ storage, storageKey }: ClerkSavedSessionOptions) {
    this.storage = serialStorage(storage);
    this.key = storageKey;
  }

  /**
   * The session holds no usable token, so it counts as expired by the clock of the device, whatever
   * that clock says.
   */
  public async read(): Promise<OidcSession | undefined> {
    const stored = await ignoreFailure(
      this.storage.get(this.key),
      'a locked storage means that this start needs the server',
    );
    const account = stored == null ? undefined : unverifiedTokenAccount(stored);
    if (stored == null || account === undefined) return undefined;
    const now = Date.now();
    return {
      subject: account.subject,
      accessToken: stored,
      issuedAt: Math.min(account.tokenIssuedAt * MILLISECONDS, now),
      expiresAt: Math.min(tokenTiming(stored).expiresAt, now),
    };
  }

  /**
   * Writes only when the account, its session or its organization changed, not for every new token.
   * A token without a readable `sub` is not saved, and nothing reports that.
   */
  public save(token: string): void {
    const account = JSON.stringify(unverifiedSignInSessionFromJwt(token));
    const saved = withoutTokenCredential(token);
    if (saved === undefined || account === this.savedAccount) return;
    this.savedAccount = account;
    void ignoreFailure(
      this.storage.set(this.key, saved),
      'without a saved session the next start needs the server',
    );
  }

  public async erase(): Promise<void> {
    this.savedAccount = undefined;
    try {
      await this.storage.delete(this.key);
    } catch {
      throw new OidcError('storage_failed');
    }
  }
}
