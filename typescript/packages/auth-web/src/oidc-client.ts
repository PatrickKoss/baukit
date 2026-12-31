import { retryableOnce } from '@baukit/async';
import {
  demandAuthentication,
  repeatedDemand,
  type AuthorizationDemand,
} from './authorization-demand.js';
import { authorizationFailureReason } from '@baukit/api-runtime/authorization-failure';
import { FailureReports } from '@baukit/api-runtime/failure-reports';
import { isSilentRefusal } from './silent-refusal.js';
import { isCallbackAddress, withoutCallbackParameters } from './callback-address.js';
import { FreshLogin } from './fresh-login.js';
import { decoratedAuthorizationState, type LoginOptions } from './login-options.js';
import { readLoginOptions, readTransaction, type LoginTransaction } from './login-transaction.js';
import { OidcError } from '@baukit/api-runtime/oidc-error';
import {
  base64UrlEncode,
  buildAuthorizationUrl,
  normalizeIssuer,
  normalizeScopes,
  randomUrlSafe,
  requiredText,
  requiredUrl,
} from './oidc-helpers.js';
import { discoverProvider } from './oidc-validation.js';

export interface OidcClientConfig {
  readonly issuer: string;
  readonly clientId: string;
  readonly redirectUri: string;
  readonly audience?: string;
  readonly resource?: string;
  /** `openid` is prepended when omitted. Defaults to `openid profile email`. */
  readonly scopes?: readonly string[];
  /** Adds `offline_access` to the requested scopes. Defaults to false. */
  readonly offlineAccess?: boolean;
  /**
   * The language the app shows, for example `() => i18n.resolvedLanguage`, sent as `ui_locales`. Read at
   * every sign-in. A value that is no language tag and an error of the function send nothing.
   */
  readonly locale?: () => string | undefined;
  /** Overrides the deterministic, issuer/client-specific storage prefix. */
  readonly storageKeyPrefix?: string;
}

export interface OidcProviderMetadata {
  readonly issuer: string;
  readonly authorizationEndpoint: string;
  readonly tokenEndpoint: string;
  readonly endSessionEndpoint?: string;
}

export interface OidcClientEnvironment {
  readonly fetch: typeof globalThis.fetch;
  readonly crypto: Crypto;
  readonly localStorage: Storage;
  readonly sessionStorage: Storage;
  readonly currentUrl: () => string;
  /** With `replace` the page takes the place of the current one, and Back skips the current one. */
  readonly navigate: (url: string, options?: { readonly replace?: boolean }) => void;
  readonly replaceUrl: (url: string) => void;
  readonly now: () => number;
}

export interface PkceAuthorizationRequest {
  readonly state: string;
  readonly challenge: string;
}

/** The verified authorization response, ready for the backend to redeem. */
export interface AuthorizationCallback {
  readonly code: string;
  readonly codeVerifier: string;
  readonly redirectUri: string;
  /** Names the page that the backend holds and returns with the session. */
  readonly returnKey?: string;
}

interface NormalizedConfig {
  readonly issuer: string;
  readonly clientId: string;
  readonly redirectUri: string;
  readonly audience?: string;
  readonly resource?: string;
  readonly scopes: readonly string[];
  readonly locale?: () => string | undefined;
  readonly storageKeyPrefix: string;
}

const NOT_SIGNED_IN = 'login_required';
const SIGNED_IN_QUESTION: AuthorizationDemand = { prompt: 'none' };

/**
 * Browser OIDC authorization-code redirect with S256 PKCE. It never redeems the
 * code and never holds tokens; `BrowserSessionClient` hands the code to the backend.
 */
export class OidcClient {
  public readonly storageKeyPrefix: string;
  private readonly config: NormalizedConfig;
  private readonly environment: OidcClientEnvironment;
  private readonly transactionStorageKey: string;
  private readonly repeatedStorageKey: string;
  private readonly answeredElsewhereStorageKey: string;
  private readonly freshLogin: FreshLogin;
  private following: (() => Promise<void>) | undefined;
  private readonly metadata = retryableOnce(() => this.requestMetadata());
  /**
   * Tells once about each distinct answer of the provider discovery that neither the network nor an outage
   * explains. The error holds no message of the provider.
   */
  public readonly subscribeFailure: FailureReports['subscribe'];

  public constructor(
    config: OidcClientConfig,
    environment: OidcClientEnvironment = browserOidcEnvironment(),
    private readonly failures = new FailureReports(),
  ) {
    this.subscribeFailure = failures.subscribe;
    this.config = normalizeConfig(config);
    this.environment = environment;
    this.storageKeyPrefix = this.config.storageKeyPrefix;
    this.transactionStorageKey = `${this.storageKeyPrefix}:transaction`;
    this.repeatedStorageKey = `${this.storageKeyPrefix}:sign-in-repeated`;
    this.answeredElsewhereStorageKey = `${this.storageKeyPrefix}:sign-in-answered-elsewhere`;
    this.freshLogin = new FreshLogin(
      environment.localStorage,
      `${this.storageKeyPrefix}:force-login`,
    );
  }

  public discover(): Promise<OidcProviderMetadata> {
    return this.metadata();
  }

  private async requestMetadata(): Promise<OidcProviderMetadata> {
    try {
      return await discoverProvider(this.config.issuer, this.environment.fetch);
    } catch (cause) {
      const isRefusal = cause instanceof OidcError && cause.status !== undefined;
      if (isRefusal) this.failures.reportRefusal(cause);
      else this.failures.report(cause);
      throw cause;
    }
  }

  /**
   * Stores the PKCE transaction in sessionStorage and navigates to the provider. A registration first
   * asks the provider without a page whether the browser is signed in there, see {@link LoginOptions}.
   */
  public login(options: LoginOptions = {}): Promise<void> {
    if (options.entry === 'register') return this.start(options, SIGNED_IN_QUESTION);
    if (options.freshLogin === true) return this.start(options, { prompt: 'login' });
    const isAnsweredElsewhere =
      this.environment.sessionStorage.getItem(this.answeredElsewhereStorageKey) !== null;
    return this.start(options, this.freshLogin.demand(this.environment.now(), isAnsweredElsewhere));
  }

  /**
   * Like `login()` right after the provider ended its session. A registration opens the form at once.
   */
  public loginAfterSignOut(options: LoginOptions = {}): Promise<void> {
    return options.entry === 'register' ? this.openRegistration(options) : this.login(options);
  }

  /**
   * Goes on with the sign-in that `completeCallback()` just rejected, and resolves `true` when the page
   * is leaving. It opens the registration form when the browser is not signed in at the provider. It
   * starts a sign-in again that ended with `already_signed_in`, once since the last sign-in of this tab.
   * It resolves `false` after any other answer.
   *
   * The new request asks for no password that the person entered since the first one. A registration
   * asks without a page of the provider. When the browser is signed in with an account from before,
   * the next `completeCallback()` rejects with `already_signed_in`.
   */
  public async continueLogin(): Promise<boolean> {
    const { following } = this;
    this.following = undefined;
    if (following === undefined) return false;
    await following();
    return true;
  }

  private openRegistration(
    options: LoginOptions,
    history?: { readonly replace: boolean },
  ): Promise<void> {
    return this.start(options, { prompt: 'create' }, { history });
  }

  private repeat({ options, startedAt }: LoginTransaction): Promise<void> {
    return this.start(
      options,
      repeatedDemand(
        options.entry,
        options.freshLogin === true || this.freshLogin.isRequired(),
        startedAt,
        this.environment.now(),
      ),
      {
        onLeave: () => {
          this.environment.sessionStorage.setItem(this.repeatedStorageKey, '1');
        },
      },
    );
  }

  private async start(
    options: LoginOptions,
    demand: AuthorizationDemand,
    {
      onLeave,
      history,
    }: {
      readonly onLeave?: () => void;
      readonly history?: { readonly replace: boolean } | undefined;
    } = {},
  ): Promise<void> {
    const metadata = await this.discover();
    const state = this.authorizationState(options);
    const verifier = randomUrlSafe(this.environment.crypto, 64);
    const challenge = base64UrlEncode(
      new Uint8Array(
        await this.environment.crypto.subtle.digest('SHA-256', new TextEncoder().encode(verifier)),
      ),
    );
    const transaction: LoginTransaction = {
      state,
      verifier,
      startedAt: this.environment.now(),
      options: readLoginOptions(options),
      isSilent: demand.prompt === 'none',
      isQuestion: demand === SIGNED_IN_QUESTION,
    };
    this.environment.sessionStorage.setItem(
      this.transactionStorageKey,
      JSON.stringify(transaction),
    );
    const authorizationUrl = buildAuthorizationUrl(this.config, metadata.authorizationEndpoint, {
      state,
      challenge,
    });
    onLeave?.();
    this.environment.navigate(demandAuthentication(authorizationUrl, demand).toString(), history);
  }

  private transaction(): LoginTransaction | undefined {
    return readTransaction(this.environment.sessionStorage.getItem(this.transactionStorageKey));
  }

  private authorizationState(options: LoginOptions): string {
    if (options.stateDecoration === undefined) {
      return randomUrlSafe(this.environment.crypto, 32);
    }
    return decoratedAuthorizationState(
      options.stateDecoration,
      this.environment.crypto.getRandomValues(new Uint8Array(32)),
    );
  }

  /**
   * Whether `completeCallback()` rejects because nobody is signed in at the provider, and
   * `continueLogin()` opens the registration form then. False once `completeCallback()` took the answer.
   */
  public opensRegistration(): boolean {
    if (!this.hasCallback()) return false;
    const { searchParams } = new URL(this.environment.currentUrl());
    const transaction = this.transaction();
    return (
      transaction?.isQuestion === true &&
      transaction.state === searchParams.get('state') &&
      searchParams.get('error') === NOT_SIGNED_IN
    );
  }

  /** Whether the current URL is an answer of the provider that `completeCallback()` did not take yet. */
  public hasCallback(): boolean {
    return isCallbackAddress(new URL(this.environment.currentUrl()), this.config.redirectUri);
  }

  /**
   * Strips the callback parameters from the URL and checks state and issuer.
   * Returns `undefined` when the current URL is not a callback on the configured redirect URI, and when
   * this tab started no sign-in. Such an answer can be a link in a mail that finished the sign-in of
   * another tab, or anybody's link, so its code is never used.
   */
  public completeCallback(): AuthorizationCallback | undefined {
    if (!this.hasCallback()) {
      return undefined;
    }
    const callback = new URL(this.environment.currentUrl());
    const code = callback.searchParams.get('code');
    const returnedState = callback.searchParams.get('state');
    const returnedIssuer = callback.searchParams.get('iss');
    const providerError = callback.searchParams.get('error');
    const description = callback.searchParams.get('error_description');
    this.environment.replaceUrl(withoutCallbackParameters(callback).toString());

    const transaction = this.transaction();
    if (transaction === undefined) {
      this.environment.sessionStorage.setItem(this.answeredElsewhereStorageKey, '1');
      return undefined;
    }
    this.clearTransaction();
    if (returnedState === null || transaction.state !== returnedState) {
      throw new OidcError('callback_state_mismatch');
    }
    if (returnedIssuer !== null && normalizeIssuer(returnedIssuer) !== this.config.issuer) {
      throw new OidcError('issuer_mismatch');
    }
    if (providerError !== null) {
      throw this.refusal(transaction, providerError, description);
    }
    if (code === null) {
      throw new OidcError('callback_state_mismatch');
    }
    if (transaction.isQuestion) {
      throw new OidcError('authorization_failed', { reason: 'already_signed_in' });
    }
    const { returnKey } = transaction.options;
    return {
      code,
      codeVerifier: transaction.verifier,
      redirectUri: this.config.redirectUri,
      ...(returnKey === undefined ? {} : { returnKey }),
    };
  }

  private refusal(
    transaction: LoginTransaction,
    error: string,
    description: string | null,
  ): OidcError {
    if (transaction.isQuestion && error === NOT_SIGNED_IN) {
      this.following = () => this.openRegistration(transaction.options, { replace: true });
      return new OidcError('authorization_failed', { reason: 'other' });
    }
    if (transaction.isSilent && isSilentRefusal(error)) {
      return new OidcError('authorization_failed', { reason: 'already_signed_in' });
    }
    if (transaction.isQuestion) {
      return new OidcError('authorization_failed', {
        reason: authorizationFailureReason(error, undefined),
      });
    }
    const reason = authorizationFailureReason(error, description);
    const isRepeated = this.environment.sessionStorage.getItem(this.repeatedStorageKey) !== null;
    if (reason === 'already_signed_in' && !isRepeated) {
      this.following = () => this.repeat(transaction);
    }
    return new OidcError('authorization_failed', { reason });
  }

  /** Makes the next `login()` request `prompt=login`, surviving reloads. */
  public requireFreshLogin(): void {
    this.freshLogin.require(this.environment.now());
    this.forgetAnswers();
  }

  /** Drops the fresh-login requirement after a successful sign-in. */
  public confirmFreshLogin(): void {
    this.freshLogin.confirm();
    this.forgetAnswers();
  }

  private forgetAnswers(): void {
    this.environment.sessionStorage.removeItem(this.repeatedStorageKey);
    this.environment.sessionStorage.removeItem(this.answeredElsewhereStorageKey);
  }

  public clearTransaction(): void {
    this.environment.sessionStorage.removeItem(this.transactionStorageKey);
  }
}

function normalizeConfig(config: OidcClientConfig): NormalizedConfig {
  const issuer = normalizeIssuer(config.issuer);
  const clientId = requiredText(config.clientId, 'OIDC client ID');
  const storageKeyPrefix =
    config.storageKeyPrefix ?? `@baukit/auth-web:${encodeURIComponent(issuer)}:${clientId}`;
  if (storageKeyPrefix.length === 0) {
    throw new TypeError('OIDC storage key prefix must not be empty.');
  }
  return {
    issuer,
    clientId,
    redirectUri: requiredUrl(config.redirectUri, 'OIDC redirect URI'),
    ...(config.audience === undefined
      ? {}
      : { audience: requiredText(config.audience, 'OIDC audience') }),
    ...(config.resource === undefined
      ? {}
      : { resource: requiredText(config.resource, 'OIDC resource') }),
    scopes: normalizeScopes(config.scopes, config.offlineAccess),
    ...(config.locale === undefined ? {} : { locale: config.locale }),
    storageKeyPrefix,
  };
}

export function browserOidcEnvironment(): OidcClientEnvironment {
  if (typeof window === 'undefined') {
    throw new Error('OidcClient requires a browser environment or an explicit environment.');
  }
  return {
    fetch: globalThis.fetch.bind(globalThis),
    crypto: globalThis.crypto,
    localStorage: window.localStorage,
    sessionStorage: window.sessionStorage,
    currentUrl: () => window.location.href,
    navigate: (url, { replace = false } = {}) => {
      if (replace) window.location.replace(url);
      else window.location.assign(url);
    },
    replaceUrl: (url) => {
      window.history.replaceState({}, '', url);
    },
    now: () => Date.now(),
  };
}
