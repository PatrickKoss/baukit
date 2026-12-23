import { retryableOnce } from '@baukit/async';
import { createClient, LoginRequiredError, RefreshError } from '@workos-inc/authkit-js';
import { isCallbackAddress, withoutCallbackParameters } from './callback-address.js';
import { OidcError } from '@baukit/api-runtime/oidc-error';
import type { LogoutOptions } from './session-events.js';
import { VendorClient } from './vendor-session.js';

export interface WorkOsWebConfig {
  readonly clientId: string;
  readonly redirectUri: string;
  readonly apiHostname?: string;
}

/**
 * Adapts AuthKit's browser SDK, including its refresh failure notification. It reports
 * `account_changed` when a refresh returns another user, as after a sign-in in another tab.
 */
export class WorkOsWebClient extends VendorClient {
  private sdk: Awaited<ReturnType<typeof createClient>> | undefined;
  private readonly loading = retryableOnce(() => this.createSdk());

  public constructor(private readonly config: WorkOsWebConfig) {
    super();
  }

  private async createSdk(): Promise<Awaited<ReturnType<typeof createClient>>> {
    this.sdk = await createClient(this.config.clientId, {
      redirectUri: this.config.redirectUri,
      ...(this.config.apiHostname === undefined ? {} : { apiHostname: this.config.apiHostname }),
      onRefresh: ({ user }) => {
        this.local.follow(user.id);
      },
      onRefreshFailure: () => {
        this.local.expire('refresh_rejected');
      },
    });
    return this.sdk;
  }

  /**
   * Starts the sign-in with the answer of WorkOS and takes it out of the address at once. Call it before
   * the router loads when the router reads the address then and writes it back later, such as Expo Router.
   * `handleCallback()` waits for the same sign-in.
   */
  public takeCallback(): void {
    const address = new URL(window.location.href);
    if (!isCallbackAddress(address, this.config.redirectUri)) return;
    void this.loading();
    window.history.replaceState(null, '', withoutCallbackParameters(address));
  }

  public hasSession(): boolean {
    return !this.local.cleared && this.sdk?.getUser() != null;
  }

  public async handleCallback(): Promise<boolean> {
    await this.loading();
    return this.hasSession();
  }

  public async login(): Promise<void> {
    const sdk = await this.loading();
    this.local.reopen(sdk.getUser()?.id);
    await sdk.signIn();
  }

  public async accessToken(
    options: { readonly forceRefresh?: boolean } = {},
  ): Promise<string | undefined> {
    const sdk = await this.loading();
    if (!this.hasSession()) return undefined;
    const { user } = this.local;
    try {
      const token = await sdk.getAccessToken(options);
      return this.local.user === user ? token : undefined;
    } catch (cause) {
      if (this.local.user !== user) return undefined;
      if (
        cause instanceof LoginRequiredError ||
        (cause instanceof RefreshError && !cause.isTransient)
      ) {
        this.local.expire('refresh_rejected');
        return undefined;
      }
      throw new OidcError('refresh_failed', { retryable: true });
    }
  }

  /**
   * Signs out at WorkOS, then runs `onSignedOut`. AuthKit drops its session before it asks WorkOS, so
   * without an answer in 10 seconds the account is signed out on this device. It rejects with
   * `logout_failed` only while AuthKit still has the session. A call during a running logout gets the
   * result of that one.
   */
  public logout(options: Pick<LogoutOptions, 'onSignedOut'> = {}): Promise<boolean> {
    return this.local.signOut({
      load: this.loading,
      end: async () => {
        await this.sdk?.signOut({ returnTo: this.config.redirectUri, navigate: false });
      },
      ended: () => this.sdk?.getUser() === null,
      leave: async () => {
        await options.onSignedOut?.();
      },
    });
  }
}
