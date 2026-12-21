import { retryableOnce } from '@baukit/async';
import { Clerk } from '@clerk/clerk-js';
import type { ClearSessionOptions, SessionExpiredEvent } from './session-events.js';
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

  public constructor(private readonly config: ClerkWebConfig) {
    this.sdk = new Clerk(config.publishableKey);
    this.sdk.addListener(({ user }) => {
      const betweenSessions = user === undefined;
      if (!betweenSessions) this.local.follow(user?.id);
    });
  }

  public hasSession(): boolean {
    return !this.local.cleared && this.sdk.session != null;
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
    const token = await this.sdk.session?.getToken({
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

  public async logout(): Promise<boolean> {
    this.clearSession();
    await this.loaded();
    await this.sdk.signOut({ redirectUrl: this.config.redirectUri });
    return true;
  }
}
