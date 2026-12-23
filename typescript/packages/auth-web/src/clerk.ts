import { isClerkSessionRefusal, isClerkSignedOutError } from '@baukit/api-runtime/clerk-refusal';
import { OidcError } from '@baukit/api-runtime/oidc-error';
import { retryableOnce, withTimeLimit } from '@baukit/async';
import { Clerk } from '@clerk/clerk-js';
import type { LogoutOptions } from './session-events.js';
import { refreshFailed, VENDOR_ANSWER_MS, VendorClient } from './vendor-session.js';

export interface ClerkWebConfig {
  readonly publishableKey: string;
  readonly redirectUri: string;
  readonly jwtTemplate?: string;
}

/**
 * Adapts Clerk's browser SDK to the product authentication contract. It reports `account_changed` or
 * `signed_out` in the tick in which the SDK changes the user, as after a sign-in in another tab.
 */
export class ClerkWebClient extends VendorClient {
  private readonly sdk: Clerk;
  private readonly loaded = retryableOnce(() => this.load());
  /** The session of a sign-out that failed. The SDK drops its own reference before it asks Clerk. */
  private held: Clerk['session'];

  public constructor(private readonly config: ClerkWebConfig) {
    super(`baukit-clerk:${config.publishableKey}`);
    this.sdk = new Clerk(config.publishableKey);
    this.sdk.addListener(({ user }) => {
      const betweenSessions = user === undefined;
      if (betweenSessions) return;
      if (user === null) this.held = undefined;
      this.local.follow(user?.id);
    });
  }

  /** True also until Clerk confirmed or refused the session of `account()`. */
  public hasSession(): boolean {
    return !this.local.cleared && (this.session() != null || this.local.user !== undefined);
  }

  /**
   * Rejects with a retryable `refresh_failed` when Clerk cannot be reached. Resolves `false` when Clerk
   * says that nobody is signed in.
   */
  public async handleCallback(): Promise<boolean> {
    return (await this.isLoaded()) && this.hasSession();
  }

  /** Rejects with a retryable `authorization_failed` when Clerk cannot be reached. */
  public async login(): Promise<void> {
    try {
      await withTimeLimit(this.loaded(), VENDOR_ANSWER_MS);
      this.local.reopen(this.sdk.user?.id);
      const { redirectUri } = this.config;
      await this.sdk.redirectToSignIn({
        signInForceRedirectUrl: redirectUri,
        signUpForceRedirectUrl: redirectUri,
      });
    } catch (cause) {
      throw new OidcError('authorization_failed', { retryable: !isClerkSignedOutError(cause) });
    }
  }

  /**
   * Rejects with a retryable `refresh_failed` and keeps the account when Clerk gives no answer within
   * 15 seconds. A session that Clerk refuses ends with `refresh_rejected`.
   */
  public async accessToken(
    options: { readonly forceRefresh?: boolean } = {},
  ): Promise<string | undefined> {
    if (!(await this.isLoaded()) || !this.hasSession()) return undefined;
    const { user } = this.local;
    const token = await this.requestToken(
      options.forceRefresh ?? false,
      () => this.local.user === user,
    );
    if (this.local.user !== user) return undefined;
    if (token == null) {
      this.local.expire('refresh_rejected');
      return undefined;
    }
    return token;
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

  /** Offline, the SDK would otherwise report an empty client, or return without being loaded. */
  private async load(): Promise<void> {
    await this.sdk.load({ experimental: { rethrowOfflineNetworkErrors: true } });
    if (!this.sdk.loaded) throw refreshFailed();
  }

  /** Resolves `false` when Clerk answered that the browser has no session. */
  private async isLoaded(): Promise<boolean> {
    try {
      await withTimeLimit(this.loaded(), VENDOR_ANSWER_MS);
      return true;
    } catch (cause) {
      if (isClerkSignedOutError(cause)) {
        this.local.follow(undefined);
        return false;
      }
      throw refreshFailed();
    }
  }

  /** Resolves `undefined` when Clerk refuses the session or the account changed meanwhile. */
  private async requestToken(
    skipCache: boolean,
    isCurrent: () => boolean,
  ): Promise<string | null | undefined> {
    const { jwtTemplate: template } = this.config;
    const token = this.session()?.getToken({
      skipCache,
      ...(template === undefined ? {} : { template }),
    });
    try {
      return await (token && withTimeLimit(token, VENDOR_ANSWER_MS));
    } catch (cause) {
      if (!isCurrent() || isClerkSessionRefusal(cause)) return undefined;
      throw refreshFailed();
    }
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
