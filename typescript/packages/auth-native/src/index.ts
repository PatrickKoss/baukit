import { retryableOnce } from '@baukit/async';
import { OidcError } from './oidc-errors.js';
import {
  assertAuthorizationSucceeded,
  discoverProvider,
  fetchSubject,
  normalizeConfig,
  refreshWindowMs,
  makeSession,
  readProviderError,
  isTerminalRefreshRejection,
  isTerminalRefreshError,
  transientRefreshError,
  parseSession,
  isTokenResponse,
  type NormalizedConfig,
  type ReceivedTokenResponse,
} from './oidc-support.js';

export {
  AUTHORIZATION_STATE_ENTROPY_BYTES,
  appearanceStateDecoration,
  decoratedAuthorizationState,
  type AppearanceMode,
  type AppearanceState,
} from './authorization-state.js';
export { OidcError, safeAuthErrorMessage, type OidcErrorCode } from './oidc-errors.js';
export { isTerminalRefreshError, normalizeIssuer } from './oidc-support.js';
export { scheduleTokenRenewal, type TokenRenewalOptions } from './token-renewal.js';

import { withProviderDeadline } from './provider-deadline.js';
import { serialStorage } from './serial-storage.js';
import { sessionExpiredEvent } from './session-expired-event.js';
import type {
  NativeOidcConfig,
  OidcProviderMetadata,
  OidcSession,
  SignInOptions,
  SignInResult,
  SignOutResult,
  SessionExpiredReason,
  ClearSessionOptions,
  ErasedProfile,
  SessionExpiredEvent,
  AuthorizationResult,
  NativeOidcEnvironment,
  SecureStoragePort,
} from './native-oidc-types.js';
export type {
  NativeOidcConfig,
  OidcProviderMetadata,
  OidcSession,
  SignInOptions,
  SignInResult,
  SignOutResult,
  SessionExpiredReason,
  ClearSessionOptions,
  ErasedProfile,
  SessionAccount,
  SessionExpiredEvent,
  SecureStoragePort,
  AuthorizationRequest,
  AuthorizationResult,
  EndSessionRequest,
  BrowserFlowPort,
  FetchPort,
  NativeTokenProtocol,
  NativeOidcEnvironment,
} from './native-oidc-types.js';

type TokenFailureCode = 'refresh_failed' | 'token_exchange_failed';
type SessionListener = (session: OidcSession | undefined) => void;
type SessionExpiredListener = (event: SessionExpiredEvent) => void;

/** Provider-neutral native OIDC client. It has no React or router dependency. */
export class NativeOidcClient {
  private readonly config: NormalizedConfig;
  private readonly environment: NativeOidcEnvironment;
  private readonly storage: SecureStoragePort;
  private readonly sessionStorageKey: string;
  private readonly forceLoginStorageKey: string;
  private readonly listeners = new Set<SessionListener>();
  private readonly sessionExpiredListeners = new Set<SessionExpiredListener>();
  private currentSession: OidcSession | undefined;
  private sessionChanges = 0;
  private initialized = false;
  private readonly initialization = retryableOnce(() => this.initializeOnce());
  private readonly metadata = retryableOnce(
    () =>
      this.environment.protocol?.discover() ??
      discoverProvider(this.config.issuer, this.environment.fetch),
  );
  private refreshPromise: Promise<string | undefined> | undefined;

  public constructor(config: NativeOidcConfig, environment: NativeOidcEnvironment) {
    this.config = normalizeConfig(config);
    this.environment = environment;
    this.storage = serialStorage(environment.storage);
    this.sessionStorageKey = `${this.config.storageKeyPrefix}.session`;
    this.forceLoginStorageKey = `${this.config.storageKeyPrefix}.force-login`;
  }

  /** Loads secure storage once. Corrupt values are removed and treated as signed out. */
  public initialize(): Promise<OidcSession | undefined> {
    if (this.initialized) {
      return Promise.resolve(this.currentSession);
    }
    return this.initialization();
  }

  /** Returns the last initialized session without performing I/O. */
  public session(): OidcSession | undefined {
    return this.currentSession;
  }

  public subscribe(listener: SessionListener): () => void {
    this.listeners.add(listener);
    return () => {
      this.listeners.delete(listener);
    };
  }

  /** Observes terminal expiry separately from explicit sign-out or manual clearing. */
  public subscribeSessionExpired(listener: SessionExpiredListener): () => void {
    this.sessionExpiredListeners.add(listener);
    return () => {
      this.sessionExpiredListeners.delete(listener);
    };
  }

  public discover(): Promise<OidcProviderMetadata> {
    return this.metadata();
  }

  public async signIn(options: SignInOptions = {}): Promise<SignInResult> {
    await this.initialize();
    const metadata = await this.discover();
    const forceLogin = await this.readForceLogin();
    let result: AuthorizationResult;
    try {
      result = await this.environment.browser.authorize({
        authorizationEndpoint: metadata.authorizationEndpoint,
        clientId: this.config.clientId,
        redirectUri: this.config.redirectUri,
        scopes: this.config.scopes,
        ...(this.config.audience === undefined ? {} : { audience: this.config.audience }),
        ...(this.config.resource === undefined ? {} : { resource: this.config.resource }),
        ...(forceLogin ? { prompt: 'login' as const } : {}),
        ...(options.stateDecoration === undefined
          ? {}
          : { stateDecoration: options.stateDecoration }),
      });
    } catch {
      throw new OidcError('authorization_failed');
    }

    if (result.type === 'cancel' || result.type === 'dismiss') {
      return { status: 'cancelled', reason: result.type };
    }
    assertAuthorizationSucceeded(result);

    const tokens = await this.exchange(
      metadata.tokenEndpoint,
      new URLSearchParams({
        grant_type: 'authorization_code',
        client_id: this.config.clientId,
        redirect_uri: this.config.redirectUri,
        code: result.code,
        code_verifier: result.codeVerifier,
      }),
      'token_exchange_failed',
    );
    const subject = await (this.environment.protocol?.subject(tokens.access_token) ??
      fetchSubject(metadata.userInfoEndpoint, tokens.access_token, this.environment.fetch));
    const session = makeSession(tokens, subject);
    this.refreshPromise = undefined;
    await this.writeSession(session);
    await this.deleteForceLoginBestEffort();
    return { status: 'success', subject };
  }

  /**
   * Returns a current token, refreshing once when needed. Resolves to `undefined` when the session
   * that was active at the call ended before the refresh did.
   */
  public async accessToken(
    options: { readonly forceRefresh?: boolean } = {},
  ): Promise<string | undefined> {
    await this.initialize();
    const session = this.currentSession;
    if (session === undefined) {
      return undefined;
    }
    const leewayMs = refreshWindowMs(
      session.issuedAt,
      session.expiresAt,
      this.config.refreshLeewayMs,
    );
    const expiresSoon = session.expiresAt <= this.environment.now() + leewayMs;
    if (options.forceRefresh !== true && !expiresSoon) {
      return session.accessToken;
    }
    if (session.refreshToken === undefined) {
      await this.expireSession('refresh_unavailable');
      return undefined;
    }
    try {
      return await this.sharedRefresh(session);
    } catch (cause) {
      if (options.forceRefresh !== true && this.stillValid(session, cause)) {
        return session.accessToken;
      }
      throw cause;
    }
  }

  private async sharedRefresh(session: OidcSession): Promise<string | undefined> {
    if (this.refreshPromise !== undefined) {
      return this.refreshPromise;
    }
    const pending = this.refresh(session);
    this.refreshPromise = pending;
    try {
      return await pending;
    } finally {
      if (this.refreshPromise === pending) {
        this.refreshPromise = undefined;
      }
    }
  }

  private stillValid(session: OidcSession, cause: unknown): boolean {
    return (
      cause instanceof OidcError &&
      cause.retryable &&
      this.currentSession === session &&
      session.expiresAt > this.environment.now()
    );
  }

  /** Clears local state, then tries the provider logout. Rejects and stays signed in when storage fails. */
  public async signOut(): Promise<SignOutResult> {
    await this.initialize();
    const session = this.currentSession;
    const idToken = session?.idToken;
    const clearing = this.clearSession();
    const changes = this.sessionChanges;
    try {
      await clearing;
    } catch (error) {
      if (this.sessionChanges === changes) this.setCurrentSession(session);
      throw error;
    }
    await this.setForceLogin();

    if (session !== undefined && this.environment.protocol?.logout !== undefined) {
      try {
        const completed = await this.environment.protocol.logout(
          session,
          this.config.postLogoutRedirectUri,
        );
        if (completed) await this.deleteForceLoginBestEffort();
        return { providerLogout: completed ? 'completed' : 'failed' };
      } catch {
        return { providerLogout: 'failed' };
      }
    }

    let metadata: OidcProviderMetadata;
    try {
      metadata = await this.discover();
    } catch {
      return { providerLogout: 'failed' };
    }
    if (metadata.endSessionEndpoint === undefined) {
      return { providerLogout: 'unavailable' };
    }

    const endpoint = new URL(metadata.endSessionEndpoint);
    endpoint.searchParams.set('client_id', this.config.clientId);
    endpoint.searchParams.set('post_logout_redirect_uri', this.config.postLogoutRedirectUri);
    if (idToken !== undefined) {
      endpoint.searchParams.set('id_token_hint', idToken);
    }
    try {
      const completed = await this.environment.browser.endSession({
        url: endpoint.toString(),
        redirectUri: this.config.postLogoutRedirectUri,
      });
      if (!completed) {
        return { providerLogout: 'failed' };
      }
      await this.deleteForceLoginBestEffort();
      return { providerLogout: 'completed' };
    } catch {
      return { providerLogout: 'failed' };
    }
  }

  /** Clears local authentication state without contacting the provider. */
  public async clearSession(options: ClearSessionOptions = {}): Promise<void> {
    if (options.reason !== undefined) {
      await this.expireSession(options.reason, options.erased);
      return;
    }
    this.refreshPromise = undefined;
    this.setCurrentSession(undefined);
    try {
      await this.storage.delete(this.sessionStorageKey);
    } catch {
      throw new OidcError('storage_failed');
    }
  }

  private async initializeOnce(): Promise<OidcSession | undefined> {
    const changesBefore = this.sessionChanges;
    let raw: string | null;
    try {
      raw = await this.storage.get(this.sessionStorageKey);
    } catch {
      throw new OidcError('storage_failed');
    }
    if (this.sessionChanges !== changesBefore) {
      this.initialized = true;
      return this.currentSession;
    }
    const session = parseSession(raw);
    if (raw !== null && session === undefined) {
      this.setCurrentSession(undefined);
      try {
        await this.storage.delete(this.sessionStorageKey);
      } catch {
        throw new OidcError('storage_failed');
      }
    } else {
      this.setCurrentSession(session);
    }
    this.initialized = true;
    if (this.config.refreshOnRestore) await this.refreshExpiredRestore();
    return this.currentSession;
  }

  private async refreshExpiredRestore(): Promise<void> {
    const session = this.currentSession;
    if (session === undefined || session.expiresAt > this.environment.now()) return;
    try {
      await this.accessToken();
    } catch (cause) {
      if (!(cause instanceof OidcError && cause.retryable)) throw cause;
    }
  }

  private async refresh(previous: OidcSession): Promise<string | undefined> {
    const refreshToken = previous.refreshToken;
    if (refreshToken === undefined) {
      return undefined;
    }
    let tokens: ReceivedTokenResponse;
    try {
      const metadata = await this.discover();
      tokens = await this.exchange(
        metadata.tokenEndpoint,
        new URLSearchParams({
          grant_type: 'refresh_token',
          client_id: this.config.clientId,
          refresh_token: refreshToken,
          scope: this.config.scopes.join(' '),
        }),
        'refresh_failed',
      );
    } catch (cause) {
      if (isTerminalRefreshError(cause)) {
        if (this.currentSession !== previous) return undefined;
        await this.expireSession('refresh_rejected');
        return undefined;
      }
      throw transientRefreshError(cause);
    }
    if (this.currentSession !== previous) return undefined;
    const session = makeSession(tokens, previous.subject, previous);
    await this.writeSession(session);
    return session.accessToken;
  }

  private exchange(
    endpoint: string,
    body: URLSearchParams,
    failureCode: TokenFailureCode,
  ): Promise<ReceivedTokenResponse> {
    return withProviderDeadline(
      (signal) => this.requestTokens(endpoint, body, failureCode, signal),
      () => new OidcError(failureCode, { retryable: failureCode === 'refresh_failed' }),
    );
  }

  private async requestTokens(
    endpoint: string,
    body: URLSearchParams,
    failureCode: TokenFailureCode,
    signal: AbortSignal,
  ): Promise<ReceivedTokenResponse> {
    let response: Response;
    try {
      response = await (this.environment.protocol?.exchange(endpoint, body, signal) ??
        this.environment.fetch(endpoint, {
          method: 'POST',
          headers: { 'content-type': 'application/x-www-form-urlencoded' },
          body,
          signal,
        }));
    } catch {
      throw new OidcError(failureCode, { retryable: failureCode === 'refresh_failed' });
    }
    const receivedAt = this.environment.now();
    if (!response.ok) {
      const providerError = await readProviderError(response);
      throw new OidcError(failureCode, {
        status: response.status,
        retryable:
          failureCode === 'refresh_failed' &&
          !isTerminalRefreshRejection(response.status, providerError),
      });
    }
    let value: unknown;
    try {
      value = await response.json();
    } catch {
      throw new OidcError('invalid_token_response');
    }
    if (!isTokenResponse(value)) {
      throw new OidcError('invalid_token_response');
    }
    return { ...value, receivedAt };
  }

  private async writeSession(session: OidcSession): Promise<void> {
    this.setCurrentSession(session);
    try {
      await this.storage.set(this.sessionStorageKey, JSON.stringify(session));
    } catch {
      throw new OidcError('storage_failed');
    }
  }

  private async readForceLogin(): Promise<boolean> {
    let stored: string | null;
    try {
      stored = await this.storage.get(this.forceLoginStorageKey);
    } catch {
      throw new OidcError('storage_failed');
    }
    if (stored === null || stored === '0') {
      return false;
    }
    if (stored !== '1') {
      await this.setForceLogin();
    }
    return true;
  }

  private async setForceLogin(): Promise<void> {
    try {
      await this.storage.set(this.forceLoginStorageKey, '1');
    } catch {
      throw new OidcError('storage_failed');
    }
  }

  private async deleteForceLoginBestEffort(): Promise<void> {
    try {
      await this.storage.delete(this.forceLoginStorageKey);
    } catch {
      // Retaining prompt=login is the fail-safe outcome when storage deletion fails.
    }
  }

  private setCurrentSession(session: OidcSession | undefined): void {
    this.currentSession = session;
    this.sessionChanges += 1;
    for (const listener of this.listeners) {
      try {
        listener(session);
      } catch {
        // Observers cannot interrupt persistence or authentication transitions.
      }
    }
  }

  private async expireSession(reason: SessionExpiredReason, erased?: ErasedProfile): Promise<void> {
    await this.clearSession();
    if (reason === 'profile_erased') await this.setForceLogin();
    else if (this.currentSession !== undefined) return;
    const event = sessionExpiredEvent(reason, erased);
    for (const listener of this.sessionExpiredListeners) {
      try {
        listener(event);
      } catch {
        // Observers cannot change the terminal unauthenticated result.
      }
    }
  }
}
