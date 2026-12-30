import { isRecord, isString, parseJson } from '@baukit/type-guards';

import type { LoginOptions } from './login-options.js';
import { readLoginOptions } from './login-transaction.js';
import type { OidcClient, OidcClientEnvironment } from './oidc-client.js';
import { randomUrlSafe } from './oidc-helpers.js';
import { afterLeaving } from './repeated-sign-in.js';
import type { LogoutOptions } from './session-events.js';

const STATE_ENTROPY_BYTES = 32;

export interface ProviderSignOutConfig {
  readonly clientId: string;
  readonly redirectUri: string;
  /** Defaults to `redirectUri`. */
  readonly postLogoutRedirectUri?: string;
}

/** The sign-out page of the provider, and the sign-in that starts when the page comes back from it. */
export class ProviderSignOut {
  private readonly storageKey: string;

  public constructor(
    private readonly oidc: OidcClient,
    private readonly environment: OidcClientEnvironment,
    private readonly config: ProviderSignOutConfig,
  ) {
    this.storageKey = `${oidc.storageKeyPrefix}:login-after-sign-out`;
  }

  /** `backendUrl` names the session that ended. Resolves whether the page is leaving. */
  public async leave(backendUrl: string | undefined, options: LogoutOptions): Promise<boolean> {
    const { endIdpSession = true, thenLogin } = options;
    const discovered = endIdpSession === 'always' && backendUrl === undefined;
    const address = discovered ? await this.discoveredUrl() : backendUrl;
    if (address !== undefined && endIdpSession !== false) {
      this.environment.navigate(
        thenLogin === undefined ? address : this.announce(address, thenLogin),
      );
      return true;
    }
    if (thenLogin === undefined) return false;
    await (endIdpSession === 'always'
      ? this.oidc.loginAfterSignOut(thenLogin)
      : this.oidc.login(thenLogin));
    return true;
  }

  /** Whether the provider sent the page back from the sign-out that `leave()` announced. */
  public hasReturned(): boolean {
    const returned = new URL(this.environment.currentUrl()).searchParams.get('state');
    return returned !== null && this.announced()?.state === returned;
  }

  /** Whether `resume()` opens the registration form. */
  public opensRegistration(): boolean {
    return this.hasReturned() && this.announced()?.login.entry === 'register';
  }

  /** Starts the announced sign-in, once. */
  public async resume(): Promise<false> {
    const announced = this.announced();
    this.environment.sessionStorage.removeItem(this.storageKey);
    const address = new URL(this.environment.currentUrl());
    address.searchParams.delete('state');
    this.environment.replaceUrl(address.toString());
    await this.oidc.loginAfterSignOut(announced?.login);
    return afterLeaving();
  }

  private announced(): { readonly state: string; readonly login: LoginOptions } | undefined {
    const value = parseJson(this.environment.sessionStorage.getItem(this.storageKey), isRecord);
    const state = value?.['state'];
    return isString(state) ? { state, login: readLoginOptions(value?.['login']) } : undefined;
  }

  private announce(address: string, options: LoginOptions): string {
    const login = readLoginOptions(options);
    const state = randomUrlSafe(this.environment.crypto, STATE_ENTROPY_BYTES);
    this.environment.sessionStorage.setItem(this.storageKey, JSON.stringify({ state, login }));
    const url = new URL(address);
    url.searchParams.set('state', state);
    return url.toString();
  }

  private async discoveredUrl(): Promise<string | undefined> {
    const { endSessionEndpoint } = await this.oidc.discover();
    if (endSessionEndpoint === undefined) return undefined;
    const url = new URL(endSessionEndpoint);
    const { clientId, redirectUri, postLogoutRedirectUri = redirectUri } = this.config;
    url.searchParams.set('client_id', clientId);
    url.searchParams.set('post_logout_redirect_uri', postLogoutRedirectUri);
    return url.toString();
  }
}
