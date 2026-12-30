import { authorizationFailureReason } from '@baukit/api-runtime/authorization-failure';
import { OidcError } from '@baukit/api-runtime/oidc-error';
import { retryableOnce, withTimeLimit } from '@baukit/async';
import { createClient, LoginRequiredError, RefreshError } from '@workos-inc/authkit-js';
import { isCallbackAddress, withoutCallbackParameters } from './callback-address.js';
import type { LogoutOptions } from './session-events.js';
import { refreshFailed, VENDOR_ANSWER_MS, VendorClient } from './vendor-session.js';

type AuthKit = Awaited<ReturnType<typeof createClient>>;

const isRefusal = (cause: unknown) =>
  cause instanceof LoginRequiredError || (cause instanceof RefreshError && !cause.isTransient);

/** AuthKit keeps it from the start of a sign-in to its answer. */
const CODE_VERIFIER_KEY = 'workos:code-verifier';

/** Whether AuthKit will redeem a code. It does not for a code that this tab did not ask for. */
function redeemsCode(redirectUri: string): boolean {
  if (typeof window === 'undefined') return false;
  const { pathname, search } = window.location;
  const redirect = new URL(redirectUri).pathname;
  return (
    [redirect, `${redirect}/`].includes(pathname) &&
    new URLSearchParams(search).has('code') &&
    window.sessionStorage.getItem(CODE_VERIFIER_KEY) !== null
  );
}

export interface WorkOsWebConfig {
  readonly clientId: string;
  readonly redirectUri: string;
  readonly apiHostname?: string;
}

/**
 * Adapts AuthKit's browser SDK, including its refresh failure notification. It reports
 * `account_changed` when another tab signed in another user, also while WorkOS cannot be reached.
 */
export class WorkOsWebClient extends VendorClient {
  private sdk: AuthKit | undefined;
  private hasFailedExchange = false;
  private refusal: OidcError | undefined;
  private readonly loading = retryableOnce(() => this.createSdk());

  public constructor(private readonly config: WorkOsWebConfig) {
    super(`baukit-workos:${config.clientId}`);
  }

  private async createSdk(): Promise<AuthKit> {
    this.hasFailedExchange ||= redeemsCode(this.config.redirectUri);
    this.sdk = await createClient(this.config.clientId, {
      redirectUri: this.config.redirectUri,
      ...(this.config.apiHostname === undefined ? {} : { apiHostname: this.config.apiHostname }),
      onRedirectCallback: () => {
        this.hasFailedExchange = false;
      },
      onRefresh: ({ user }) => {
        this.local.follow(user.id);
      },
      onRefreshFailure: () => {
        this.local.refuse();
      },
    });
    this.local.followOtherTabs();
    return this.sdk;
  }

  /**
   * Starts the sign-in with the answer of WorkOS and takes it out of the address at once. Call it before
   * the router loads when the router reads the address then and writes it back later, such as Expo Router.
   * `handleCallback()` waits for the same sign-in.
   */
  public takeCallback(): void {
    this.takeRefusal();
    const address = new URL(window.location.href);
    if (!isCallbackAddress(address, this.config.redirectUri)) return;
    void this.loading();
    window.history.replaceState(null, '', withoutCallbackParameters(address));
  }

  /**
   * AuthKit ignores an answer without a code. It sends no `state` to compare, so the verifier tells
   * whether this tab waits for an answer. Removing it keeps a later link from being taken for one.
   */
  private takeRefusal(): void {
    if (typeof window === 'undefined') return;
    const parameters = new URLSearchParams(window.location.search);
    const error = parameters.get('error');
    if (error === null || parameters.has('code')) return;
    const address = new URL(window.location.href);
    if (!isCallbackAddress(address, this.config.redirectUri)) return;
    window.history.replaceState(null, '', withoutCallbackParameters(address));
    if (window.sessionStorage.getItem(CODE_VERIFIER_KEY) === null) return;
    window.sessionStorage.removeItem(CODE_VERIFIER_KEY);
    const reason = authorizationFailureReason(error, undefined);
    this.refusal = new OidcError('authorization_failed', { reason });
  }

  /** True also until WorkOS confirmed or refused the session of `account()`. */
  public hasSession(): boolean {
    return !this.local.cleared && (this.sdk?.getUser() != null || this.local.user !== undefined);
  }

  /**
   * Rejects with a retryable `refresh_failed` when WorkOS cannot be reached. Resolves `false` when nobody
   * is signed in. Rejects with `authorization_failed` and a `reason` when the person declined or WorkOS
   * refused a sign-in of this tab, and takes that answer out of the address. Rejects with
   * `token_exchange_failed` when WorkOS did not finish a sign-in of this tab. AuthKit does not tell whether
   * WorkOS refused the code or could not be reached. An account from before stays signed in both times.
   */
  public async handleCallback(): Promise<boolean> {
    this.takeRefusal();
    if (this.refusal !== undefined) throw this.refusal;
    await this.loaded();
    if (this.hasFailedExchange) throw new OidcError('token_exchange_failed');
    if (this.isUnconfirmed()) await this.accessToken();
    return this.hasSession();
  }

  /** Rejects with a retryable `authorization_failed` when the sign-in page cannot be opened. */
  public async login(): Promise<void> {
    try {
      const sdk = await withTimeLimit(this.loading(), VENDOR_ANSWER_MS);
      this.local.reopen(sdk.getUser()?.id);
      await sdk.signIn();
    } catch (cause) {
      this.failures.report(cause);
      throw new OidcError('authorization_failed', { retryable: true });
    }
  }

  /**
   * Rejects with a retryable `refresh_failed` and keeps the account when WorkOS gives no answer within
   * 15 seconds. A session that WorkOS refuses ends with `refresh_rejected`.
   */
  public async accessToken(
    options: { readonly forceRefresh?: boolean } = {},
  ): Promise<string | undefined> {
    const sdk = await this.loaded();
    if (!this.hasSession()) return undefined;
    const { user } = this.local;
    this.local.followSaved();
    if (this.local.user !== user) return undefined;
    const forceRefresh = options.forceRefresh === true || this.isUnconfirmed();
    try {
      const token = await withTimeLimit(sdk.getAccessToken({ forceRefresh }), VENDOR_ANSWER_MS);
      return this.local.user === user ? token : undefined;
    } catch (cause) {
      const isRefused = isRefusal(cause);
      if (!isRefused) this.failures.report(cause);
      if (this.local.user !== user) return undefined;
      if (!isRefused) throw refreshFailed();
      this.local.refuse();
      return undefined;
    }
  }

  /**
   * Signs out at WorkOS, then runs `onSignedOut`. AuthKit drops its session before it asks WorkOS, so
   * without an answer in 10 seconds the account is signed out on this device. It rejects with
   * `logout_failed` while AuthKit still has the session or has not confirmed the account. A call during a running logout gets the
   * result of that one. `thenLogin` opens the sign-in page of WorkOS afterwards, which takes no `entry`.
   */
  public logout(options: Pick<LogoutOptions, 'onSignedOut' | 'thenLogin'> = {}): Promise<boolean> {
    let isUnconfirmed = false;
    return this.local.signOut({
      load: this.loading,
      end: async () => {
        isUnconfirmed = this.isUnconfirmed();
        if (isUnconfirmed) throw refreshFailed();
        await this.sdk?.signOut({ returnTo: this.config.redirectUri, navigate: false });
      },
      ended: () => !isUnconfirmed && this.sdk?.getUser() === null,
      leave: async () => {
        await options.onSignedOut?.();
        if (options.thenLogin !== undefined) await this.login();
      },
    });
  }

  private async loaded(): Promise<AuthKit> {
    try {
      return await withTimeLimit(this.loading(), VENDOR_ANSWER_MS);
    } catch (cause) {
      this.failures.report(cause);
      throw refreshFailed();
    }
  }

  /**
   * AuthKit names no user when its first refresh got no answer, and the one before when another tab
   * signed in another user. Its next refresh confirms the account.
   */
  private isUnconfirmed(): boolean {
    const confirmed = this.sdk?.getUser()?.id;
    const { user } = this.local;
    return (
      this.hasSession() && (confirmed === undefined || (user !== undefined && confirmed !== user))
    );
  }
}
