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
import { sessionExpiredEvent } from './session-expired-event.js';
import { tokenTiming } from './workos.js';

export interface ClerkNativePort {
  subject(): string | undefined;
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
  private readonly ready: Promise<void>;
  private resolveReady: (() => void) | undefined;

  public constructor() {
    this.ready = new Promise((resolve) => {
      this.resolveReady = resolve;
    });
  }

  public bind(port: ClerkNativePort): void {
    this.port = port;
    this.resolveReady?.();
    this.resolveReady = undefined;
  }

  public async initialize(): Promise<OidcSession | undefined> {
    await this.accessToken();
    return this.current;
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

  public subscribeSessionExpired(listener: (event: SessionExpiredEvent) => void): () => void {
    this.expired.add(listener);
    return () => {
      this.expired.delete(listener);
    };
  }

  public async accessToken(
    options: { readonly forceRefresh?: boolean } = {},
  ): Promise<string | undefined> {
    await this.ready;
    const port = this.port;
    if (this.cleared || port?.subject() === undefined) {
      this.setSession(undefined);
      return undefined;
    }
    const requestedIn = this.transitions;
    const token = await port.getToken(options.forceRefresh ?? false);
    if (this.transitions !== requestedIn) return undefined;
    const issuedAt = Date.now();
    if (token === null) {
      const hadSession = this.current !== undefined;
      if (hadSession) await this.expireSession('refresh_rejected');
      else await this.clearSession();
      return undefined;
    }
    const timing = tokenTiming(token);
    if (timing.subject !== port.subject()) throw new OidcError('invalid_token_response');
    this.setSession({
      subject: timing.subject,
      accessToken: token,
      issuedAt,
      expiresAt: timing.expiresAt,
    });
    return token;
  }

  public async signIn(): Promise<SignInResult> {
    await this.ready;
    if (this.port === undefined) throw new OidcError('authorization_failed');
    if (!(await this.port.signIn())) return { status: 'cancelled', reason: 'cancel' };
    this.cleared = false;
    this.transitions += 1;
    this.signIns += 1;
    await this.accessToken({ forceRefresh: true });
    if (this.current === undefined) throw new OidcError('authorization_failed');
    return { status: 'success', subject: this.current.subject };
  }

  public clearSession(options: ClearSessionOptions = {}): Promise<void> {
    if (options.reason !== undefined) return this.expireSession(options.reason, options.erased);
    this.cleared = true;
    this.transitions += 1;
    this.setSession(undefined);
    return Promise.resolve();
  }

  /**
   * Ends the session at Clerk first. After `failed` the account is still signed in. An account that
   * signs in before Clerk answers stays signed in, whatever the result is.
   */
  public async signOut(): Promise<SignOutResult> {
    await this.ready;
    if (this.port === undefined) {
      await this.clearSession();
      return { providerLogout: 'unavailable' };
    }
    const { signIns } = this;
    const subject = this.port.subject();
    this.transitions += 1;
    try {
      await this.port.signOut();
    } catch {
      return { providerLogout: 'failed' };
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
    await this.clearSession();
    for (const listener of this.expired) {
      try {
        listener(sessionExpiredEvent(reason, erased));
      } catch {
        // Observers cannot interrupt session expiry.
      }
    }
  }
}
