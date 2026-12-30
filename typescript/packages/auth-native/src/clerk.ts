import {
  OidcError,
  type ClearSessionOptions,
  type ErasedProfile,
  type OidcSession,
  type SessionExpiredEvent,
  type SessionExpiredReason,
  type SignInResult,
  type SignOutResult,
} from './index.js';
import { ignoreFailure } from '@baukit/async';
import { isClerkSessionRefusal, isClerkSignedOutError } from '@baukit/api-runtime/clerk-refusal';
import { ClerkSavedSession, type ClerkSavedSessionOptions } from './clerk-saved-session.js';
import { FailureReports } from '@baukit/api-runtime/failure-reports';
import { withinStartWait, withProviderDeadline } from './provider-deadline.js';
import { sessionExpiredEvent } from './session-expired-event.js';
import { localTokenExpiry, tokenTiming } from './workos.js';

const refreshFailed = () => new OidcError('refresh_failed', { retryable: true });

export interface ClerkNativePort {
  subject(): string | undefined;
  isPending?(): boolean;
  getToken(skipCache: boolean): Promise<string | null>;
  signIn(): Promise<boolean>;
  signOut(): Promise<void>;
}

/** Keeps SDK session transitions behind the native authentication contract. */
export class ClerkNativeClient {
  private port: ClerkNativePort | undefined;
  private current: OidcSession | undefined;
  private cleared = false;
  /** Counts sign-ins and clearings, so a token requested before one is dropped. */
  private transitions = 0;
  private signIns = 0;
  private readonly listeners = new Set<(session: OidcSession | undefined) => void>();
  private readonly expired = new Set<(event: SessionExpiredEvent) => void>();
  private readonly failures = new FailureReports();
  private readonly saved: ClerkSavedSession | undefined;
  /** True while `current` comes from the device and Clerk has not confirmed it. */
  private isRestored = false;
  private isRefused = false;
  /** Set when `initialize` returned before Clerk answered. The next `bind` publishes the answer. */
  private isAnswerDue = false;
  private isSigningOut = false;
  private readonly loadEnded: Promise<void>;
  private endWait: () => void = () => undefined;
  private isWaitOver = false;

  /** With a storage, a person who was signed in stays signed in on a start without Clerk. */
  public constructor(savedSession?: ClerkSavedSessionOptions) {
    this.saved = savedSession === undefined ? undefined : new ClerkSavedSession(savedSession);
    this.loadEnded = new Promise((resolve) => {
      this.endWait = resolve;
    });
  }

  /**
   * Connects the SDK. A client with a saved session takes a port without a subject as signed out, so
   * bind only when the SDK got its client from Clerk.
   */
  public bind(port: ClerkNativePort): void {
    this.port = port;
    this.isRefused = false;
    this.endWait();
    if (this.isAnswerDue) void ignoreFailure(this.accessToken(), 'the next token request retries');
  }

  /**
   * Tells the client that the SDK failed to load, so a start stops waiting. The saved session ends only
   * when Clerk itself says that the person is signed out.
   */
  public async loadFailed(cause: unknown): Promise<void> {
    this.reportFailure(cause);
    this.isRefused = isClerkSignedOutError(cause);
    this.endWait();
    if (this.isRefused && this.isRestored) await this.expireSession('refresh_rejected');
  }

  /** Tells `subscribeFailure` about a failure that somebody else handles. */
  public reportFailure(cause: unknown): void {
    this.failures.report(cause);
  }

  /** Waits at most 5 s for Clerk. A session that arrives later reaches the subscribers. */
  public async initialize(): Promise<OidcSession | undefined> {
    const { transitions } = this;
    const saved = this.saved?.read();
    this.isAnswerDue = true;
    try {
      await withinStartWait(this.accessToken());
    } catch (cause) {
      if (!(cause instanceof OidcError && cause.retryable)) throw cause;
    }
    const session = await saved;
    if (transitions === this.transitions) await this.restore(session);
    return this.current;
  }

  private async restore(session: OidcSession | undefined): Promise<void> {
    if (session === undefined || this.current !== undefined) return;
    const isOtherAccount =
      this.port !== undefined &&
      this.port.isPending?.() !== true &&
      this.port.subject() !== session.subject;
    if (this.isRefused || isOtherAccount) {
      await this.saved?.erase();
      return;
    }
    this.isRestored = true;
    this.setSession(session);
  }

  public session(): OidcSession | undefined {
    return this.current;
  }

  public subscribe(listener: (session: OidcSession | undefined) => void): () => void {
    this.listeners.add(listener);
    return () => {
      this.listeners.delete(listener);
    };
  }

  /**
   * Observes failures of a load or of a token request that neither the network nor a sign-out explains,
   * once each. The client retries them.
   */
  public readonly subscribeFailure = this.failures.subscribe;

  public subscribeSessionExpired(listener: (event: SessionExpiredEvent) => void): () => void {
    this.expired.add(listener);
    return () => {
      this.expired.delete(listener);
    };
  }

  public async accessToken(
    options: { readonly forceRefresh?: boolean } = {},
  ): Promise<string | undefined> {
    await this.whenReady();
    if (this.cleared) return undefined;
    const port = this.readyPort();
    const subject = port.subject();
    if (subject === undefined) {
      await this.endSignedOutSession();
      return undefined;
    }
    if (this.isRestored && this.current?.subject !== subject) await this.clearSavedSession();
    const requestedIn = this.transitions;
    const justIssued = options.forceRefresh ?? false;
    const token = await this.requestToken(port, justIssued);
    if (this.transitions !== requestedIn) return undefined;
    this.isAnswerDue = false;
    const issuedAt = Date.now();
    if (token === null) {
      const hadSession = this.current !== undefined;
      if (hadSession) await this.expireSession('refresh_rejected');
      else await this.clearSession();
      return undefined;
    }
    const timing = tokenTiming(token);
    if (timing.subject !== port.subject()) throw new OidcError('invalid_token_response');
    this.isRestored = false;
    this.saved?.save(token);
    this.setSession({
      subject: timing.subject,
      accessToken: token,
      issuedAt,
      expiresAt: localTokenExpiry(timing, issuedAt, { justIssued }),
    });
    return token;
  }

  private readyPort(): ClerkNativePort {
    const { port } = this;
    if (port === undefined || port.isPending?.() === true) throw refreshFailed();
    return port;
  }

  /** Resolves to `null` when Clerk says that the session is gone. */
  private async requestToken(port: ClerkNativePort, skipCache: boolean): Promise<string | null> {
    try {
      return await withProviderDeadline(() => port.getToken(skipCache), refreshFailed);
    } catch (cause) {
      if (isClerkSessionRefusal(cause)) return null;
      this.reportFailure(cause);
      throw refreshFailed();
    }
  }

  /** Clerk loaded without a user. While a sign-out runs, that is no expiry. */
  private async endSignedOutSession(): Promise<void> {
    if (this.isSigningOut) return;
    this.isAnswerDue = false;
    if (this.isRestored) await this.expireSession('refresh_rejected');
    else await this.clearSavedSession();
  }

  private async clearSavedSession(): Promise<void> {
    this.isRestored = false;
    this.setSession(undefined);
    await this.saved?.erase();
  }

  /** Waits for `bind`, for a failed load or for the limit. After that it never waits again. */
  private async whenReady(): Promise<void> {
    if (this.port !== undefined || this.isWaitOver) return;
    await withinStartWait(this.loadEnded);
    this.isWaitOver = true;
  }

  public async signIn(): Promise<SignInResult> {
    await this.whenReady();
    if (this.port === undefined) throw new OidcError('authorization_failed', { retryable: true });
    if (!(await this.port.signIn())) return { status: 'cancelled', reason: 'cancel' };
    this.cleared = false;
    this.transitions += 1;
    this.signIns += 1;
    await this.accessToken({ forceRefresh: true });
    if (this.current === undefined) throw new OidcError('authorization_failed');
    return { status: 'success', subject: this.current.subject };
  }

  public async clearSession(options: ClearSessionOptions = {}): Promise<void> {
    if (options.reason !== undefined) {
      await this.expireSession(options.reason, options.erased);
      return;
    }
    this.cleared = true;
    this.transitions += 1;
    await this.clearSavedSession();
  }

  /**
   * Ends the session at Clerk first. After `failed`, also without network, the account is still signed in. An account that
   * signs in before Clerk answers stays signed in, whatever the result is.
   */
  public async signOut(): Promise<SignOutResult> {
    await this.whenReady();
    const { port, signIns } = this;
    if (port === undefined) return { providerLogout: 'failed' };
    const subject = port.subject();
    this.transitions += 1;
    this.isSigningOut = true;
    try {
      await port.signOut();
    } catch {
      return { providerLogout: 'failed' };
    } finally {
      this.isSigningOut = false;
    }
    const isReplaced =
      this.signIns !== signIns || (this.current !== undefined && this.current.subject !== subject);
    if (!isReplaced) await this.clearSession();
    return { providerLogout: 'completed' };
  }

  private setSession(session: OidcSession | undefined): void {
    if (session?.accessToken === this.current?.accessToken) return;
    this.current = session;
    for (const listener of this.listeners) listener(session);
  }

  private async expireSession(reason: SessionExpiredReason, erased?: ErasedProfile): Promise<void> {
    const cleared = this.clearSession();
    for (const listener of this.expired) {
      try {
        listener(sessionExpiredEvent(reason, erased));
      } catch {
        // Observers cannot interrupt session expiry.
      }
    }
    await cleared;
  }
}
