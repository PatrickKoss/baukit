import { retryableOnce } from '@baukit/async';
import { OidcError } from '@baukit/api-runtime/oidc-error';
import {
  assertAuthorizationSucceeded,
  signInPage,
  discoverProvider,
  endSessionUrl,
  fetchSubject,
  normalizeConfig,
  refreshWindowMs,
  makeSession,
  isTerminalRefreshError,
  transientRefreshError,
  parseSession,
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
export type { AuthorizationFailureReason } from '@baukit/api-runtime/authorization-failure';
export * from '@baukit/api-runtime/oidc-error';
export { isTerminalRefreshError, normalizeIssuer } from './oidc-support.js';
export { subscribeAccountState, type AccountState } from './account-state.js';
export { scheduleTokenRenewal, type TokenRenewalOptions } from './token-renewal.js';

import { FailureReports } from '@baukit/api-runtime/failure-reports';
import { PendingSignIn } from './pending-sign-in.js';
import { withinStartWait } from './provider-deadline.js';
import { serialStorage } from './serial-storage.js';
import { sessionExpiredEvent } from './session-expired-event.js';
import { exchangeTokens } from './token-exchange.js';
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
  StartedAuthorization,
  EndSessionRequest,
  BrowserFlowPort,
  FetchPort,
  NativeTokenProtocol,
  NativeOidcEnvironment,
} from './native-oidc-types.js';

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
  private readonly pendingSignIn: PendingSignIn;
  private readonly failures = new FailureReports();
  private currentSession: OidcSession | undefined;
  private sessionChanges = 0;
  private initialized = false;
  private readonly initialization = retryableOnce(() => this.initializeOnce());
  private readonly metadata = retryableOnce(() =>
    this.failures.watch(
      this.environment.protocol?.discover() ??
        discoverProvider(this.config.issuer, this.environment.fetch),
    ),
  );
  private refreshPromise: Promise<string | undefined> | undefined;

  public constructor(config: NativeOidcConfig, environment: NativeOidcEnvironment) {
    this.config = normalizeConfig(config);
    this.environment = environment;
    this.storage = serialStorage(environment.storage);
    this.sessionStorageKey = `${this.config.storageKeyPrefix}.session`;
    this.forceLoginStorageKey = `${this.config.storageKeyPrefix}.force-login`;
    this.pendingSignIn = new PendingSignIn(
      { ...environment, storage: this.storage },
      `${this.config.storageKeyPrefix}.pending-sign-in`,
      this.config.redirectUri,
    );
  }

  /**
   * Loads secure storage once. Corrupt values are removed and treated as signed out. With `startLink`
   * it also finishes a sign-in that the end of the process interrupted, and rejects when that fails.
   */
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

  /** Observes failures that neither the network nor a sign-out explains, such as a wrong issuer, once each. */
  public readonly subscribeFailure = this.failures.subscribe;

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
    const forceLogin = options.freshLogin === true || (await this.readForceLogin());
    let result: AuthorizationResult;
    try {
      result = await this.environment.browser.authorize({
        authorizationEndpoint: metadata.authorizationEndpoint,
        clientId: this.config.clientId,
        redirectUri: this.config.redirectUri,
        scopes: this.config.scopes,
        ...(this.config.audience === undefined ? {} : { audience: this.config.audience }),
        ...(this.config.resource === undefined ? {} : { resource: this.config.resource }),
        ...signInPage(options.entry, forceLogin, this.config.locale),
        ...(options.stateDecoration === undefined
          ? {}
          : { stateDecoration: options.stateDecoration }),
        ...(this.environment.startLink === undefined
          ? {}
          : { beforeOpen: (started) => this.pendingSignIn.remember(started) }),
      });
    } catch {
      throw new OidcError('authorization_failed');
    } finally {
      await this.pendingSignIn.forget();
    }

    if (result.type === 'cancel' || result.type === 'dismiss') {
      return { status: 'cancelled', reason: result.type };
    }
    assertAuthorizationSucceeded(result);

    const session = await this.failures.watch(this.redeem(metadata, result));
    await this.startSession(session);
    return { status: 'success', subject: session.subject };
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

    try {
      const completed = await this.environment.browser.endSession({
        url: endSessionUrl(metadata.endSessionEndpoint, this.config, session?.idToken),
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
    void this.pendingSignIn.forget();
    try {
      await this.storage.delete(this.sessionStorageKey);
    } catch {
      throw new OidcError('storage_failed');
    }
  }

  private async redeem(
    metadata: OidcProviderMetadata,
    answer: Extract<AuthorizationResult, { readonly type: 'success' }>,
  ): Promise<OidcSession> {
    const tokens = await exchangeTokens(this.environment, {
      endpoint: metadata.tokenEndpoint,
      body: new URLSearchParams({
        grant_type: 'authorization_code',
        client_id: this.config.clientId,
        redirect_uri: this.config.redirectUri,
        code: answer.code,
        code_verifier: answer.codeVerifier,
      }),
      failureCode: 'token_exchange_failed',
    });
    const subject = await (this.environment.protocol?.subject(tokens.access_token) ??
      fetchSubject(metadata.userInfoEndpoint, tokens.access_token, this.environment.fetch));
    return makeSession(tokens, subject);
  }

  private async startSession(session: OidcSession): Promise<void> {
    this.refreshPromise = undefined;
    await this.writeSession(session);
    await this.deleteForceLoginBestEffort();
  }

  private async finishInterruptedSignIn(): Promise<void> {
    const changesBefore = this.sessionChanges;
    const answer = await this.pendingSignIn.takeAnswer();
    if (answer === undefined) return;
    assertAuthorizationSucceeded(answer);
    const session = await this.failures.watch(this.redeem(await this.discover(), answer));
    if (this.sessionChanges === changesBefore) await this.startSession(session);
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
    try {
      await (session === undefined ? this.finishInterruptedSignIn() : this.pendingSignIn.forget());
    } finally {
      this.initialized = true;
    }
    if (this.config.refreshOnRestore) await this.refreshExpiredRestore();
    return this.currentSession;
  }

  private async refreshExpiredRestore(): Promise<void> {
    const session = this.currentSession;
    if (session === undefined || session.expiresAt > this.environment.now()) return;
    try {
      await withinStartWait(this.accessToken());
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
      tokens = await exchangeTokens(this.environment, {
        endpoint: metadata.tokenEndpoint,
        body: new URLSearchParams({
          grant_type: 'refresh_token',
          client_id: this.config.clientId,
          refresh_token: refreshToken,
          scope: this.config.scopes.join(' '),
        }),
        failureCode: 'refresh_failed',
      });
    } catch (cause) {
      if (isTerminalRefreshError(cause)) {
        if (this.currentSession !== previous) return undefined;
        await this.expireSession('refresh_rejected');
        return undefined;
      }
      this.failures.report(cause);
      throw transientRefreshError(cause);
    }
    if (this.currentSession !== previous) return undefined;
    const session = makeSession(tokens, previous.subject, previous);
    await this.writeSession(session);
    return session.accessToken;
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
    const cleared = this.clearSession();
    const flagged = reason === 'profile_erased' ? this.setForceLogin() : undefined;
    const event = sessionExpiredEvent(reason, erased);
    for (const listener of this.sessionExpiredListeners) {
      try {
        listener(event);
      } catch {
        // Observers cannot change the terminal unauthenticated result.
      }
    }
    await Promise.all([cleared, flagged]);
  }
}
