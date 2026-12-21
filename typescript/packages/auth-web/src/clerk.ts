import { retryableOnce } from '@baukit/async';
import { Clerk } from '@clerk/clerk-js';
import { OidcError } from './oidc-errors.js';
import type { ClearSessionOptions, LogoutOptions, SessionExpiredEvent } from './session-events.js';
import { VendorSession } from './vendor-session.js';

export interface ClerkWebConfig {
  readonly publishableKey: string;
  readonly redirectUri: string;
  readonly jwtTemplate?: string;
}

/**
 * Adapts Clerk's browser SDK to the product authentication contract. It reports `account_changed` or
 * `signed_out` in the tick in which the SDK changes the user, as after a sign-in in another tab.
 */
export class ClerkWebClient {
  private readonly sdk: Clerk;
  private readonly loaded = retryableOnce(() => this.sdk.load());
  private readonly local = new VendorSession();
  /** The session of a sign-out that failed. The SDK drops its own reference before it asks Clerk. */
  private held: Clerk['session'];

  public constructor(private readonly config: ClerkWebConfig) {
    this.sdk = new Clerk(config.publishableKey);
    this.sdk.addListener(({ user }) => {
      const betweenSessions = user === undefined;
      if (betweenSessions) return;
      if (user === null) this.held = undefined;
      this.local.follow(user?.id);
    });
  }

  public hasSession(): boolean {
    return !this.local.cleared && this.session() != null;
  }

  public async handleCallback(): Promise<boolean> {
    await this.loaded();
    return this.hasSession();
  }

  public async login(): Promise<void> {
    await this.loaded();
    this.local.reopen(this.sdk.user?.id);
    await this.sdk.redirectToSignIn({ signInForceRedirectUrl: this.config.redirectUri });
  }

  public async accessToken(
    options: { readonly forceRefresh?: boolean } = {},
  ): Promise<string | undefined> {
    await this.loaded();
    if (!this.hasSession()) return undefined;
    const { user } = this.local;
    const token = await this.session()?.getToken({
      skipCache: options.forceRefresh ?? false,
      ...(this.config.jwtTemplate === undefined ? {} : { template: this.config.jwtTemplate }),
    });
    if (this.local.user !== user) return undefined;
    if (token == null) {
      this.local.expire('refresh_rejected');
      return undefined;
    }
    return token;
  }

  public subscribeSessionExpired(listener: (event: SessionExpiredEvent) => void): () => void {
    return this.local.subscribe(listener);
  }

  public clearSession(options: ClearSessionOptions = {}): void {
    this.local.clear(options);
  }

  /**
   * Signs out at Clerk, then runs `onSignedOut` and opens the redirect URI. When Clerk did not end
   * the session or does not answer in 10 seconds, it rejects with `logout_failed` and the account stays
   * signed in. A call during a running logout gets the result of that one.
   */
  public logout(options: Pick<LogoutOptions, 'onSignedOut'> = {}): Promise<boolean> {
    return this.local.signOut({
      load: this.loaded,
      end: () => {
        this.held = this.session();
        return this.sdk.signOut(() => {
          this.assertEnded();
        });
      },
      ended: () => this.sdk.user === null,
      leave: async () => {
        this.held = undefined;
        await options.onSignedOut?.();
        await this.sdk.navigate(this.config.redirectUri);
      },
    });
  }

  private session(): Clerk['session'] {
    return this.sdk.session ?? this.held;
  }

  /** The SDK reports a sign-out also when it could not reach Clerk, and then keeps its sessions. */
  private assertEnded(): void {
    if ((this.sdk.client?.signedInSessions.length ?? 0) > 0) {
      throw new OidcError('logout_failed', { retryable: true });
    }
  }
}
