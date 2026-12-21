import { OidcError } from './oidc-errors.js';
import {
  sessionExpiredEvent,
  type ClearSessionOptions,
  type ErasedProfile,
  type SessionExpiredEvent,
  type SessionExpiredReason,
} from './session-events.js';

/** The local side of a session that a vendor SDK owns and can move to another user on its own. */
export class VendorSession {
  /** The user of the SDK session. `undefined` while nobody is signed in or after a local clear. */
  public user: string | undefined;
  public cleared = false;
  private ending = false;
  private readonly listeners = new Set<(event: SessionExpiredEvent) => void>();

  /** Lets the SDK session count again after a local clear. */
  public reopen(user: string | undefined): void {
    this.cleared = false;
    this.user = user;
  }

  /** Takes the user the SDK reports and tells listeners when the one before is no longer signed in. */
  public follow(user: string | undefined): void {
    if (this.cleared || this.ending) return;
    const previous = this.user;
    this.user = user;
    if (previous === undefined || previous === user) return;
    this.notify(user === undefined ? 'signed_out' : 'account_changed');
  }

  /** Ends the session at the vendor first. When `end` rejects, the session goes on. */
  public async signOut(end: () => Promise<void>): Promise<void> {
    this.ending = true;
    try {
      await end();
    } catch {
      throw new OidcError('logout_failed', { retryable: true });
    } finally {
      this.ending = false;
    }
    this.clear();
  }

  public subscribe(listener: (event: SessionExpiredEvent) => void): () => void {
    this.listeners.add(listener);
    return () => {
      this.listeners.delete(listener);
    };
  }

  public clear(options: ClearSessionOptions = {}): void {
    if (options.reason !== undefined) {
      this.expire(options.reason, options.erased);
      return;
    }
    this.cleared = true;
    this.user = undefined;
  }

  public expire(reason: SessionExpiredReason, erased?: ErasedProfile): void {
    this.clear();
    this.notify(reason, erased);
  }

  private notify(reason: SessionExpiredReason, erased?: ErasedProfile): void {
    for (const listener of this.listeners) {
      try {
        listener(sessionExpiredEvent(reason, erased));
      } catch {
        // Observers cannot interrupt session expiry.
      }
    }
  }
}
