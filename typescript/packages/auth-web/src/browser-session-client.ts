import type { LoginOptions } from './login-options.js';
import {
  browserSessionEnvironment,
  readAccountHint,
  readEndSessionUrl,
  readSessionMessage,
  type AccountHint,
  type BrowserSessionEnvironment,
  type IssuedSession,
  type SessionChannel,
  type SessionMessage,
  type SignedOutReason,
  localExpiry,
  signedOutEvent,
  signedOutMessage,
} from './browser-session-support.js';
import { isRetryableStatus, requestLogout } from './logout-request.js';
import { OidcClient, type OidcClientConfig } from './oidc-client.js';
import { OidcError } from './oidc-errors.js';
import { requiredUrl } from './oidc-helpers.js';
import { readIssuedSession, readJson } from './session-response.js';
import {
  sessionExpiredEvent,
  type ClearSessionOptions,
  type ErasedProfile,
  type LogoutOptions,
  type SessionExpiredEvent,
  type SessionExpiredListener,
} from './session-events.js';

export interface BrowserSessionClientConfig extends OidcClientConfig {
  /** Origin (and optional base path) of the backend that mounts `/auth/session`. */
  readonly apiBaseUrl: string;
  /** Defaults to 30 seconds. */
  readonly refreshLeewaySeconds?: number;
}

export const BROWSER_SESSION_PATH = '/auth/session';
export const BROWSER_SESSION_HEADER = 'X-Baukit-Session';

const DEFAULT_REFRESH_LEEWAY_SECONDS = 30;
const MS_PER_SECOND = 1000;
const HTTP_NO_CONTENT = 204;
const HTTP_UNAUTHORIZED = 401;
/** How long a tab that waited for the refresh lock waits for the winner's token. */
export const SESSION_HANDOFF_TIMEOUT_MS = 2000;
/** The refresh POST is aborted after this long so a hanging backend cannot hold the refresh lock. */
export const REFRESH_TIMEOUT_MS = 10_000;

type SessionEndpoint = 'exchange' | 'refresh' | 'logout';

interface RunningLogout {
  readonly subject: string | undefined;
  readonly result: Promise<boolean>;
}

interface MemoryToken extends IssuedSession {
  readonly receivedAt: number;
}

/**
 * Browser sign-in against the product backend's `/auth/session` routes. The
 * backend holds the refresh token behind an HttpOnly cookie; the access token
 * lives only in this object's memory.
 */
export class BrowserSessionClient {
  private readonly oidc: OidcClient;
  private readonly environment: BrowserSessionEnvironment;
  private readonly sessionBaseUrl: string;
  private readonly refreshLeewayMs: number;
  private readonly accountStorageKey: string;
  private readonly lockName: string;
  private readonly generationStorageKey: string;
  private readonly sessionWaiters = new Set<() => void>();
  private readonly channel: SessionChannel | undefined;
  private readonly listeners = new Set<SessionExpiredListener>();
  private token: MemoryToken | undefined;
  /** The account this tab shows. The account hint can already name the one from another tab. */
  private subject: string | undefined;
  private callbackPromise: Promise<boolean> | undefined;
  private refreshPromise: Promise<string | undefined> | undefined;
  private runningLogout: RunningLogout | undefined;
  private revision = 0;

  public constructor(
    config: BrowserSessionClientConfig,
    environment: BrowserSessionEnvironment = browserSessionEnvironment(),
  ) {
    this.oidc = new OidcClient(config, environment);
    this.environment = environment;
    this.sessionBaseUrl = `${requiredUrl(config.apiBaseUrl, 'API base URL').replace(/\/+$/u, '')}${BROWSER_SESSION_PATH}`;
    this.refreshLeewayMs = refreshLeewayMs(config.refreshLeewaySeconds);
    const prefix = this.oidc.storageKeyPrefix;
    this.accountStorageKey = `${prefix}:account`;
    this.lockName = `${prefix}:refresh`;
    this.generationStorageKey = `${prefix}:session-generation`;
    this.subject = this.account()?.subject;
    this.channel = environment.openChannel?.(`${prefix}:session`);
    this.channel?.subscribe((message) => {
      this.receive(readSessionMessage(message));
    });
  }

  /** True while a token is in memory or the account hint says this browser signed in. */
  public hasSession(): boolean {
    return this.token !== undefined || this.account() !== undefined;
  }

  /** The signed-in account, readable offline. */
  public account(): AccountHint | undefined {
    return readAccountHint(this.environment.localStorage.getItem(this.accountStorageKey));
  }

  /** `options` carries UI state and the registration entry, see {@link LoginOptions}. */
  public login(options: LoginOptions = {}): Promise<void> {
    return this.oidc.login(options);
  }

  /** Returns one shared promise so repeated effects cannot redeem a code twice. */
  public handleCallback(): Promise<boolean> {
    this.callbackPromise ??= this.handleCallbackOnce();
    return this.callbackPromise;
  }

  /** Refreshes once when an account hint exists, as on page load. */
  public async restore(): Promise<boolean> {
    return (await this.getAccessToken()) !== undefined;
  }

  /**
   * Resolves the in-memory access token, refreshing it near expiry or when
   * forced. A retryable failure (network, timeout, 429, 5xx) keeps returning
   * the current token while it has not expired; once it has, the call rejects
   * with a retryable `OidcError` and keeps the account hint. Only a 401 signs out.
   * Resolves `undefined` when another account signed in during the call.
   */
  public getAccessToken(
    options: { readonly forceRefresh?: boolean } = {},
  ): Promise<string | undefined> {
    const token = this.token;
    if (token !== undefined && options.forceRefresh !== true && this.isFresh(token)) {
      return Promise.resolve(token.accessToken);
    }
    const hint = this.account();
    if (token === undefined && hint === undefined) {
      return Promise.resolve(undefined);
    }
    this.refreshPromise ??= this.coordinatedRefresh(this.revision).finally(() => {
      this.refreshPromise = undefined;
    });
    const subject = this.subject ?? hint?.subject;
    return this.refreshPromise.then((accessToken) =>
      subject === this.subject ? accessToken : undefined,
    );
  }

  public accessToken(
    options: { readonly forceRefresh?: boolean } = {},
  ): Promise<string | undefined> {
    return this.getAccessToken(options);
  }

  /**
   * Observes sign-out by expiry, erasure or another tab, not this tab's own `clearSession()`.
   * The reason `account_changed` means that another account signed in in this browser. After an
   * erasure other tabs get `profile_erased` only when `clearSession()` named the erased profile.
   */
  public onSessionExpired(listener: SessionExpiredListener): () => void {
    this.listeners.add(listener);
    return () => {
      this.listeners.delete(listener);
    };
  }

  public subscribeSessionExpired(listener: SessionExpiredListener): () => void {
    return this.onSessionExpired(listener);
  }

  /**
   * Ends the backend session, then signs out every tab and makes the next `login()` send
   * `prompt=login`. By default it then navigates to the IdP end-session URL the backend returns
   * and resolves `true`; the page is leaving, so the caller must not start another navigation.
   * Pass `{ endIdpSession: false }` to stay on the page, for example before switching accounts.
   *
   * Repeats a 429 or 5xx twice, for 45 seconds at most. That includes the wait for another tab that
   * refreshes or signs out. When the backend still did not end the session, it rejects with
   * `logout_failed` and every tab stays signed in, also offline. A later call tries again. A call
   * during a running logout gets the result of that one, and its options do not count.
   *
   * When another account signed in before the logout was done, it resolves `false` and that account stays
   * signed in. `onSignedOut` does not run then, because `account_changed` already told the listeners.
   */
  public logout(options: LogoutOptions = {}): Promise<boolean> {
    const running = this.runningLogout;
    if (running !== undefined && !this.replaced(running.subject)) return running.result;
    const { subject } = this;
    const result = this.endSession(subject, options).finally(() => {
      if (this.runningLogout?.result === result) this.runningLogout = undefined;
    });
    this.runningLogout = { subject, result };
    return result;
  }

  /** Clears local state in every tab without contacting the backend. */
  public clearSession(options: ClearSessionOptions = {}): void {
    if (options.reason !== undefined) {
      this.expire(options.reason, options.erased);
      return;
    }
    this.clearLocal();
    this.broadcast({ type: 'signed-out', cause: 'cleared' });
  }

  public dispose(): void {
    this.channel?.close();
  }

  private async handleCallbackOnce(): Promise<boolean> {
    const callback = this.oidc.completeCallback();
    if (callback === undefined) {
      return false;
    }
    const revision = this.revision;
    let response: Response;
    try {
      response = await this.post('exchange', callback);
    } catch {
      throw new OidcError('token_exchange_failed');
    }
    if (!response.ok) {
      throw new OidcError('token_exchange_failed', { status: response.status });
    }
    const session = await readIssuedSession(response);
    if (this.revision === revision) {
      this.accept(session, { newSignIn: true });
      this.oidc.confirmFreshLogin();
    }
    return true;
  }

  private async endSession(subject: string | undefined, options: LogoutOptions): Promise<boolean> {
    this.oidc.requireFreshLogin();
    const hadHint = this.account() !== undefined;
    const answer = await requestLogout({
      send: (signal) => this.post('logout', undefined, signal),
      now: () => this.environment.now(),
      exclusively: (work) => this.exclusively(work),
      replaced: () => this.replaced(subject),
      endedElsewhere: () => hadHint && this.account() === undefined,
      end: () => {
        this.countSession();
        this.clearSession();
      },
    });
    if (answer.status === 'replaced') return false;
    await options.onSignedOut?.();
    const { response } = answer;
    if (response === undefined || response.status === HTTP_NO_CONTENT) return false;
    if (options.endIdpSession === false) return false;
    const endSessionUrl = readEndSessionUrl(await readJson(response));
    if (endSessionUrl === undefined) return false;
    this.environment.navigate(endSessionUrl);
    return true;
  }

  /** Whether this browser holds the session of another account than `subject`. */
  private replaced(subject: string | undefined): boolean {
    return [this.subject, this.account()?.subject].some(
      (current) => current !== undefined && current !== subject,
    );
  }

  private coordinatedRefresh(requestedAt: number): Promise<string | undefined> {
    const generation = this.sessionGeneration();
    return this.exclusively(() => this.refreshUnlessSettled(requestedAt, generation));
  }

  /** One tab at a time refreshes or ends the session. */
  private exclusively<T>(work: () => Promise<T>): Promise<T> {
    const { locks } = this.environment;
    return locks === undefined ? work() : locks.request(this.lockName, work);
  }

  /** Skips the request when another tab refreshed or signed out while this one waited. */
  private async refreshUnlessSettled(
    requestedAt: number,
    generation: number,
  ): Promise<string | undefined> {
    if (this.revision === requestedAt && this.sessionGeneration() !== generation) {
      await this.nextSession();
    }
    const current = this.token;
    if (this.revision !== requestedAt) {
      if (current === undefined) {
        return undefined;
      }
      if (this.isFresh(current)) {
        return current.accessToken;
      }
    }
    const controller = new AbortController();
    const timer = setTimeout(() => {
      controller.abort();
    }, REFRESH_TIMEOUT_MS);
    try {
      return await this.refresh(controller.signal);
    } catch (error) {
      return this.unexpiredTokenOr(error);
    } finally {
      clearTimeout(timer);
    }
  }

  /** Keeps a still-valid token through a retryable refresh failure. */
  private unexpiredTokenOr(error: unknown): string {
    const current = this.token;
    const retryable = error instanceof OidcError && error.retryable;
    if (retryable && current !== undefined && current.expiresAt > this.environment.now()) {
      return current.accessToken;
    }
    throw error;
  }

  private async refresh(signal: AbortSignal): Promise<string | undefined> {
    const revision = this.revision;
    let response: Response;
    try {
      response = await this.post('refresh', undefined, signal);
    } catch {
      throw new OidcError('refresh_failed', { retryable: true });
    }
    if (response.status === HTTP_UNAUTHORIZED) {
      if (this.revision === revision) {
        this.expire('refresh_rejected');
      }
      return this.token?.accessToken;
    }
    if (!response.ok) {
      throw new OidcError('refresh_failed', {
        status: response.status,
        retryable: isRetryableStatus(response.status),
      });
    }
    const session = await readIssuedSession(response).catch((error: unknown) => {
      throw signal.aborted ? new OidcError('refresh_failed', { retryable: true }) : error;
    });
    if (this.revision !== revision) {
      return this.token?.accessToken;
    }
    this.accept(session, { newSignIn: false });
    return session.accessToken;
  }

  private accept(issued: IssuedSession, options: { readonly newSignIn: boolean }): void {
    const session: IssuedSession = {
      accessToken: issued.accessToken,
      expiresAt: localExpiry(issued, this.environment.now()),
      subject: issued.subject,
    };
    const accountChanged = this.remember(session);
    this.countSession();
    const hint = this.account();
    if (options.newSignIn || hint?.subject !== session.subject) {
      const next: AccountHint = { subject: session.subject, signedInAt: this.environment.now() };
      this.environment.localStorage.setItem(this.accountStorageKey, JSON.stringify(next));
    }
    this.broadcast({
      type: 'session',
      accessToken: session.accessToken,
      expiresAt: session.expiresAt,
      subject: session.subject,
    });
    if (accountChanged && !options.newSignIn) {
      this.notify(sessionExpiredEvent('account_changed'));
    }
  }

  /** Returns whether the session belongs to another account than the one before. */
  private remember(session: IssuedSession): boolean {
    const accountChanged = this.subject !== undefined && this.subject !== session.subject;
    this.revision += 1;
    this.subject = session.subject;
    this.token = {
      accessToken: session.accessToken,
      expiresAt: session.expiresAt,
      subject: session.subject,
      receivedAt: this.environment.now(),
    };
    return accountChanged;
  }

  private receive(message: SessionMessage | undefined): void {
    if (message === undefined) {
      return;
    }
    if (message.type === 'session') {
      const accountChanged = this.remember(message);
      this.releaseSessionWaiters();
      if (accountChanged) {
        this.notify(sessionExpiredEvent('account_changed'));
      }
      return;
    }
    this.revision += 1;
    this.token = undefined;
    this.subject = undefined;
    this.releaseSessionWaiters();
    this.notify(signedOutEvent(message));
  }

  /** Tells a tab that waits for the lock that a session message is on its way. */
  private countSession(): void {
    this.environment.localStorage.setItem(
      this.generationStorageKey,
      String(this.sessionGeneration() + 1),
    );
  }

  /** Counts sessions issued or ended in any tab; it holds no token or expiry. */
  private sessionGeneration(): number {
    const value = Number(this.environment.localStorage.getItem(this.generationStorageKey));
    return Number.isSafeInteger(value) ? value : 0;
  }

  /** Resolves when another tab's session message arrives or the handoff times out. */
  private nextSession(): Promise<void> {
    return new Promise((resolve) => {
      const done = () => {
        clearTimeout(timer);
        this.sessionWaiters.delete(done);
        resolve();
      };
      const timer = setTimeout(done, SESSION_HANDOFF_TIMEOUT_MS);
      this.sessionWaiters.add(done);
    });
  }

  private releaseSessionWaiters(): void {
    for (const done of [...this.sessionWaiters]) {
      done();
    }
  }

  private expire(reason: SignedOutReason, erased?: ErasedProfile): void {
    this.clearLocal();
    if (reason === 'profile_erased') {
      this.oidc.requireFreshLogin();
    }
    this.broadcast(signedOutMessage(reason, erased));
    this.notify(sessionExpiredEvent(reason, erased));
  }

  private clearLocal(): void {
    this.revision += 1;
    this.token = undefined;
    this.subject = undefined;
    this.environment.localStorage.removeItem(this.accountStorageKey);
    this.oidc.clearTransaction();
  }

  private notify(event: SessionExpiredEvent): void {
    for (const listener of this.listeners) {
      try {
        listener(event);
      } catch {
        // Observers cannot change the terminal unauthenticated result.
      }
    }
  }

  private broadcast(message: SessionMessage): void {
    this.channel?.postMessage(message);
  }

  private isFresh(token: MemoryToken): boolean {
    const window = Math.min(this.refreshLeewayMs, (token.expiresAt - token.receivedAt) / 2);
    return token.expiresAt > this.environment.now() + window;
  }

  private post(endpoint: SessionEndpoint, body?: object, signal?: AbortSignal): Promise<Response> {
    return this.environment.fetch(`${this.sessionBaseUrl}/${endpoint}`, {
      method: 'POST',
      ...(signal === undefined ? {} : { signal }),
      credentials: 'include',
      cache: 'no-store',
      headers:
        body === undefined
          ? { [BROWSER_SESSION_HEADER]: '1' }
          : { [BROWSER_SESSION_HEADER]: '1', 'content-type': 'application/json' },
      ...(body === undefined ? {} : { body: JSON.stringify(body) }),
    });
  }
}

function refreshLeewayMs(seconds = DEFAULT_REFRESH_LEEWAY_SECONDS): number {
  if (!Number.isFinite(seconds) || seconds < 0) {
    throw new RangeError('OIDC refresh leeway must be a non-negative number.');
  }
  return seconds * MS_PER_SECOND;
}
