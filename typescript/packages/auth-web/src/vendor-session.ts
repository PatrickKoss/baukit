import { withTimeLimit } from '@baukit/async';
import { OidcError } from './oidc-errors.js';
import {
  sessionExpiredEvent,
  type ClearSessionOptions,
  type ErasedProfile,
  type SessionExpiredEvent,
  type SessionExpiredReason,
} from './session-events.js';

/** For loading the SDK and again for its sign-out. An SDK has no limit of its own. */
const VENDOR_TIMEOUT_MS = 10_000;

export interface VendorSignOut {
  readonly load: () => Promise<unknown>;
  /** Ends the session at the vendor. */
  readonly end: () => Promise<void>;
  /** Whether the SDK holds no session any more. Decides when `end` rejects or gets no answer. */
  readonly ended: () => boolean;
  /** Runs once the account is signed out. */
  readonly leave: () => Promise<void>;
}

/** The local side of a session that a vendor SDK owns and can move to another user on its own. */
export class VendorSession {
  /** The user of the SDK session. `undefined` while nobody is signed in or after a local clear. */
  public user: string | undefined;
  public cleared = false;
  private ending = false;
  private running: Promise<boolean> | undefined;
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

  /** Signs out as the steps say. A call during a running sign-out gets the result of that one. */
  public signOut(steps: VendorSignOut): Promise<boolean> {
    this.running ??= this.runSignOut(steps).finally(() => {
      this.running = undefined;
    });
    return this.running;
  }

  private async runSignOut({ load, end, ended, leave }: VendorSignOut): Promise<boolean> {
    try {
      await withTimeLimit(load(), VENDOR_TIMEOUT_MS);
      this.ending = true;
      await withTimeLimit(end(), VENDOR_TIMEOUT_MS);
    } catch {
      if (!ended()) throw new OidcError('logout_failed', { retryable: true });
    } finally {
      this.ending = false;
    }
    this.clear();
    await leave();
    return true;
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

/** What the clients of all vendors do the same way with their local session. */
export class VendorClient {
  protected readonly local = new VendorSession();

  public subscribeSessionExpired(listener: (event: SessionExpiredEvent) => void): () => void {
    return this.local.subscribe(listener);
  }

  public clearSession(options: ClearSessionOptions = {}): void {
    this.local.clear(options);
  }
}
