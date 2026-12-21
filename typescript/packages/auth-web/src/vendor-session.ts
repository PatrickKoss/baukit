import type {
  ClearSessionOptions,
  SessionExpiredEvent,
  SessionExpiredReason,
} from './session-events.js';

/** The local side of a session that a vendor SDK owns and can move to another user on its own. */
export class VendorSession {
  /** The user of the SDK session. `undefined` while nobody is signed in or after a local clear. */
  public user: string | undefined;
  public cleared = false;
  private readonly listeners = new Set<(event: SessionExpiredEvent) => void>();

  /** Lets the SDK session count again after a local clear. */
  public reopen(user: string | undefined): void {
    this.cleared = false;
    this.user = user;
  }

  /** Takes the user the SDK reports and tells listeners when the one before is no longer signed in. */
  public follow(user: string | undefined): void {
    if (this.cleared) return;
    const previous = this.user;
    this.user = user;
    if (previous === undefined || previous === user) return;
    this.notify(user === undefined ? 'signed_out' : 'account_changed');
  }

  public subscribe(listener: (event: SessionExpiredEvent) => void): () => void {
    this.listeners.add(listener);
    return () => {
      this.listeners.delete(listener);
    };
  }

  public clear(options: ClearSessionOptions = {}): void {
    if (options.reason !== undefined) {
      this.expire(options.reason);
      return;
    }
    this.cleared = true;
    this.user = undefined;
  }

  public expire(reason: SessionExpiredReason): void {
    this.clear();
    this.notify(reason);
  }

  private notify(reason: SessionExpiredReason): void {
    for (const listener of this.listeners) {
      try {
        listener({ type: 'session-expired', reason });
      } catch {
        // Observers cannot interrupt session expiry.
      }
    }
  }
}
