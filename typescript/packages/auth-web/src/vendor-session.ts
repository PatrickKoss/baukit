import { FailureReports } from '@baukit/api-runtime/failure-reports';
import { OidcError } from '@baukit/api-runtime/oidc-error';
import { withTimeLimit } from '@baukit/async';
import type { AccountHint } from './browser-session-support.js';
import {
  sessionExpiredEvent,
  type ClearSessionOptions,
  type ErasedProfile,
  type SessionExpiredEvent,
  type SessionExpiredReason,
} from './session-events.js';
import { VendorAccount } from './vendor-account.js';

/** For loading the SDK and again for its sign-out. An SDK has no limit of its own. */
const VENDOR_TIMEOUT_MS = 10_000;

/** For an answer about the session. The SDKs repeat a failed request for up to minutes. */
export const VENDOR_ANSWER_MS = 15_000;

/**
 * For one step of loading the SDK. The SDKs repeat a failed request for about 35 seconds, and a request
 * without an answer would otherwise block every later call until the page loads again.
 */
export const VENDOR_STEP_MS = 45_000;

export const refreshFailed = (): OidcError => new OidcError('refresh_failed', { retryable: true });

export interface VendorSignOut {
  readonly load: () => Promise<unknown>;
  /** Ends the session at the vendor. */
  readonly end: () => Promise<void>;
  /** Whether the SDK holds no session any more. Decides when `end` rejects or gets no answer. */
  readonly ended: () => boolean;
  /** Runs once the account is signed out. */
  readonly leave: () => Promise<void>;
}

interface RunningSignOut {
  readonly result: Promise<boolean>;
  readonly isLeaving: () => boolean;
}

/** The local side of a session that a vendor SDK owns and can move to another user on its own. */
export class VendorSession {
  /**
   * The user of the SDK session, and until the SDK reports one, the saved account. `undefined` while
   * nobody is signed in or after a local clear.
   */
  public user: string | undefined;
  public cleared = false;
  /** The last user the SDK reported. A local clear keeps it. */
  private latest: string | undefined;
  /** Counts the changes to another account. A sign-out belongs to the account before the change. */
  private changes = 0;
  private endingFor: number | undefined;
  private running: RunningSignOut | undefined;
  private readonly listeners = new Set<(event: SessionExpiredEvent) => void>();

  public constructor(
    private readonly saved: VendorAccount,
    private readonly report: (failure: unknown) => void,
  ) {
    this.user = saved.read()?.subject;
    this.latest = this.user;
  }

  /** The account that signed in last and was not signed out, also while the SDK cannot confirm it. */
  public account(): AccountHint | undefined {
    return this.saved.read();
  }

  /** Lets the SDK session count again after a local clear. */
  public reopen(user: string | undefined): void {
    this.cleared = false;
    this.take(user);
  }

  /** Takes the user the SDK reports and tells listeners when the one before is no longer signed in. */
  public follow(user: string | undefined): void {
    const isOwnSignOut = user === undefined && this.endingFor === this.changes;
    if (this.cleared || isOwnSignOut) return;
    const previous = this.user;
    this.take(user);
    if (user === undefined) this.saved.forget();
    if (previous === undefined || previous === user) return;
    this.notify(user === undefined ? 'signed_out' : 'account_changed');
  }

  /** For an SDK whose tabs share one session without telling each other about a new user. */
  public followOtherTabs(): void {
    this.saved.subscribe(() => {
      this.followSaved();
    });
  }

  /** Takes the account another tab saved, for a page that got no event of the browser. */
  public followSaved(): void {
    const saved = this.saved.read()?.subject;
    if (saved !== undefined && this.user !== undefined) this.follow(saved);
  }

  private take(user: string | undefined): void {
    this.user = user;
    if (user === undefined) return;
    if (this.latest !== undefined && this.latest !== user) {
      this.changes += 1;
      this.running = undefined;
    }
    this.latest = user;
    this.saved.save(user);
  }

  /**
   * Signs out as the steps say. A call during a running sign-out of the same account gets the result of
   * that one. During `leave` it resolves `false` at once, or starts anew when somebody signed in since.
   * Resolves `false` when another account signed in meanwhile, which then stays signed in.
   */
  public signOut(steps: VendorSignOut): Promise<boolean> {
    if (this.running?.isLeaving() === false) return this.running.result;
    if (this.running !== undefined && this.user === undefined) return Promise.resolve(false);
    let isLeaving = false;
    const leave = () => {
      isLeaving = true;
      return steps.leave();
    };
    const result = this.runSignOut({ ...steps, leave }).finally(() => {
      if (this.running?.result === result) this.running = undefined;
    });
    this.running = { result, isLeaving: () => isLeaving };
    return result;
  }

  private async runSignOut({ load, end, ended, leave }: VendorSignOut): Promise<boolean> {
    const { changes } = this;
    const isReplaced = () => this.changes !== changes;
    try {
      await withTimeLimit(load(), VENDOR_TIMEOUT_MS);
      if (isReplaced()) return false;
      this.endingFor = changes;
      await withTimeLimit(end(), VENDOR_TIMEOUT_MS);
    } catch (cause) {
      this.report(cause);
      if (!isReplaced() && !ended()) throw new OidcError('logout_failed', { retryable: true });
    } finally {
      if (this.endingFor === changes) this.endingFor = undefined;
    }
    if (isReplaced()) return false;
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
    this.saved.forget();
  }

  public expire(reason: SessionExpiredReason, erased?: ErasedProfile): void {
    this.clear();
    this.notify(reason, erased);
  }

  /** For a session that the vendor refuses. A running sign-out of the same account ends it without this. */
  public refuse(): void {
    if (this.endingFor !== this.changes) this.expire('refresh_rejected');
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
  protected readonly local: VendorSession;
  protected readonly failures = new FailureReports();
  /**
   * Tells once about each distinct failure of the vendor SDK that the client hides behind its retries and that
   * neither the network nor a sign-out explains. The error holds names, codes, a status and stack frames, and
   * no message of the vendor.
   */
  public readonly subscribeFailure = this.failures.subscribe;

  public constructor(storagePrefix: string) {
    this.local = new VendorSession(new VendorAccount(storagePrefix), this.failures.report);
  }

  /**
   * The account that signed in last in this browser and was not signed out. It stays readable while the
   * vendor cannot be reached, and then nobody confirmed that its session still exists.
   */
  public account(): AccountHint | undefined {
    return this.local.account();
  }

  public subscribeSessionExpired(listener: (event: SessionExpiredEvent) => void): () => void {
    return this.local.subscribe(listener);
  }

  public clearSession(options: ClearSessionOptions = {}): void {
    this.local.clear(options);
  }
}
