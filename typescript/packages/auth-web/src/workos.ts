import { createClient, LoginRequiredError, RefreshError } from '@workos-inc/authkit-js';
import { OidcError } from './oidc-errors.js';
import { SharedLoad } from './shared-load.js';
import type {
  ClearSessionOptions,
  SessionExpiredEvent,
  SessionExpiredReason,
} from './session-events.js';

export interface WorkOsWebConfig {
  readonly clientId: string;
  readonly redirectUri: string;
  readonly apiHostname?: string;
}

/** Adapts AuthKit's browser SDK, including its refresh failure notification. */
export class WorkOsWebClient {
  private sdk: Awaited<ReturnType<typeof createClient>> | undefined;
  private readonly loading = new SharedLoad(() => this.createSdk());
  private cleared = false;
  private readonly listeners = new Set<(event: SessionExpiredEvent) => void>();

  public constructor(private readonly config: WorkOsWebConfig) {}

  private async createSdk(): Promise<Awaited<ReturnType<typeof createClient>>> {
    this.sdk = await createClient(this.config.clientId, {
      redirectUri: this.config.redirectUri,
      ...(this.config.apiHostname === undefined ? {} : { apiHostname: this.config.apiHostname }),
      onRefreshFailure: () => {
        this.expireSession('refresh_rejected');
      },
    });
    return this.sdk;
  }

  public hasSession(): boolean {
    return !this.cleared && this.sdk?.getUser() != null;
  }

  public async handleCallback(): Promise<boolean> {
    await this.loading.get();
    return this.hasSession();
  }

  public async login(): Promise<void> {
    this.cleared = false;
    await (await this.loading.get()).signIn();
  }

  public async accessToken(
    options: { readonly forceRefresh?: boolean } = {},
  ): Promise<string | undefined> {
    const sdk = await this.loading.get();
    if (!this.hasSession()) return undefined;
    try {
      return await sdk.getAccessToken(options);
    } catch (cause) {
      if (
        cause instanceof LoginRequiredError ||
        (cause instanceof RefreshError && !cause.isTransient)
      ) {
        this.expireSession('refresh_rejected');
        return undefined;
      }
      throw new OidcError('refresh_failed', { retryable: true });
    }
  }

  public subscribeSessionExpired(listener: (event: SessionExpiredEvent) => void): () => void {
    this.listeners.add(listener);
    return () => {
      this.listeners.delete(listener);
    };
  }

  public clearSession(options: ClearSessionOptions = {}): void {
    if (options.reason !== undefined) {
      this.expireSession(options.reason);
      return;
    }
    this.cleared = true;
  }

  public async logout(): Promise<boolean> {
    this.clearSession();
    await (
      await this.loading.get()
    ).signOut({ returnTo: this.config.redirectUri, navigate: false });
    return true;
  }

  private expireSession(reason: SessionExpiredReason): void {
    this.clearSession();
    for (const listener of this.listeners) {
      try {
        listener({ type: 'session-expired', reason });
      } catch {
        // Observers cannot interrupt session expiry.
      }
    }
  }
}
