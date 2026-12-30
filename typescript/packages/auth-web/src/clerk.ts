import { isClerkSessionRefusal, isClerkSignedOutError } from '@baukit/api-runtime/clerk-refusal';
import { OidcError } from '@baukit/api-runtime/oidc-error';
import { createStuckWorkWatch, retryableOnce, withTimeLimit } from '@baukit/async';
import { Clerk } from '@clerk/clerk-js';
import type { LogoutOptions } from './session-events.js';
import { refreshFailed, VENDOR_ANSWER_MS, VENDOR_STEP_MS, VendorClient } from './vendor-session.js';

/** The client that the SDK makes up when it starts without an answer of Clerk and without a cookie. */
const UNANSWERED_CLIENT_ID = 'client_init';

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
  private readonly watchToken = createStuckWorkWatch(VENDOR_STEP_MS);
  /** Whether Clerk said who is signed in. An SDK that started without its answer reports nobody. */
  private answer: 'awaited' | 'missing' | 'given' = 'awaited';

  public constructor(private readonly config: ClerkWebConfig) {
    super(`baukit-clerk:${config.publishableKey}`);
    this.sdk = new Clerk(config.publishableKey);
    this.sdk.addListener(({ user }) => {
      const betweenSessions = user === undefined;
      const isUnproven = user === null && !this.isSignedOut();
      if (betweenSessions || isUnproven) return;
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
      this.local.reopen((this.sdk.user ?? this.session()?.user)?.id);
      const { redirectUri } = this.config;
      await this.sdk.redirectToSignIn({
        signInForceRedirectUrl: redirectUri,
        signUpForceRedirectUrl: redirectUri,
      });
    } catch (cause) {
      this.failures.report(cause);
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
      this.local.refuse();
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
      end: () =>
        this.sdk.signOut(() => {
          this.assertEnded();
        }),
      ended: () => this.isSignedOut(),
      leave: async () => {
        await options.onSignedOut?.();
        await this.sdk.navigate(this.config.redirectUri);
      },
    });
  }

  /** Offline, the SDK would otherwise report an empty client, or return without being loaded. */
  private async load(): Promise<void> {
    const answer =
      this.answer === 'missing'
        ? this.sdk.__internal_reloadInitialResources()
        : this.sdk.load({ experimental: { rethrowOfflineNetworkErrors: true } });
    await withTimeLimit(answer, VENDOR_STEP_MS);
    const isMadeUp = this.sdk.user == null && this.sdk.client?.id === UNANSWERED_CLIENT_ID;
    if (isMadeUp) this.answer = 'missing';
    if (!this.sdk.loaded || isMadeUp) throw refreshFailed();
    await this.activate();
    this.answer = 'given';
    if (this.isSignedOut()) this.local.follow(undefined);
  }

  /** An SDK that started without an answer of Clerk does not sign in the session of a later one. */
  private async activate(): Promise<void> {
    const { client, session } = this.sdk;
    if (session != null || client === undefined) return;
    const { lastActiveSessionId, signedInSessions } = client;
    const next =
      signedInSessions.find(({ id }) => id === lastActiveSessionId) ?? signedInSessions[0];
    if (next === undefined) return;
    await withTimeLimit(this.sdk.setActive({ session: next.id }), VENDOR_STEP_MS, () => {
      next.clearCache();
    });
  }

  /** Resolves `false` when Clerk answered that the browser has no session. */
  private async isLoaded(): Promise<boolean> {
    try {
      await withTimeLimit(this.loaded(), VENDOR_ANSWER_MS);
      return true;
    } catch (cause) {
      this.failures.report(cause);
      if (isClerkSignedOutError(cause)) {
        this.local.follow(undefined);
        return false;
      }
      throw refreshFailed();
    }
  }

  /**
   * Resolves `undefined` when Clerk refuses the session or the account changed meanwhile. The SDK shares
   * a running request with every later call and drops the late answer of one that left its cache. So a
   * request leaves the cache only when it gets no answer at all.
   */
  private async requestToken(
    skipCache: boolean,
    isCurrent: () => boolean,
  ): Promise<string | null | undefined> {
    const { jwtTemplate: template } = this.config;
    const session = this.session();
    const token = session?.getToken({
      skipCache,
      ...(template === undefined ? {} : { template }),
    });
    if (token === undefined) return undefined;
    this.watchToken(token, () => {
      session?.clearCache();
    });
    try {
      return await withTimeLimit(token, VENDOR_ANSWER_MS);
    } catch (cause) {
      this.failures.report(cause);
      if (!isCurrent() || isClerkSessionRefusal(cause)) return undefined;
      throw refreshFailed();
    }
  }

  /**
   * The SDK drops its own session before it asks Clerk to end it, and when Clerk cannot confirm it. Until
   * Clerk ends the session, the client still lists it.
   */
  private session(): Clerk['session'] {
    const { user } = this.local;
    const isOfUser = (session: { readonly user: { readonly id: string } | null }): boolean =>
      user !== undefined && session.user?.id === user;
    return this.sdk.session ?? this.sdk.client?.signedInSessions.find(isOfUser);
  }

  /** The SDK also reports nobody while Clerk gave no answer, and while the session still exists. */
  private isSignedOut(): boolean {
    return this.answer === 'given' && this.sdk.user === null && this.session() == null;
  }

  /** The SDK reports a sign-out also when it could not reach Clerk, and then keeps its sessions. */
  private assertEnded(): void {
    if ((this.sdk.client?.signedInSessions.length ?? 0) > 0) {
      throw new OidcError('logout_failed', { retryable: true });
    }
  }
}
