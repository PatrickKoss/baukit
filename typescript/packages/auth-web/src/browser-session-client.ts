import type { LoginOptions } from './login-options.js';
import {
  browserSessionEnvironment,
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
import { isRetryableStatus, LOGOUT_TIMEOUT_MS, requestLogout } from './logout-request.js';
import { OidcClient, type OidcClientConfig } from './oidc-client.js';
import { OidcError } from './oidc-errors.js';
import { requiredUrl } from './oidc-helpers.js';
import { SessionHandoff } from './session-handoff.js';
import { SessionRecord } from './session-record.js';
import { readIssuedSession, readJson } from './session-response.js';
import {
  sessionExpiredEvent,
  type ClearSessionOptions,
  type ErasedProfile,
  type LogoutOptions,
  type SessionExpiredEvent,
  type SessionExpiredListener,
} from './session-events.js';
import { SessionTurns, withAbort } from './session-turns.js';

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
/** The refresh POST is aborted after this long so a hanging backend cannot hold the refresh lock. */
export const REFRESH_TIMEOUT_MS = 10_000;
/** As long as one logout attempt: the backend can wait for its lock and then for the identity provider. */
const EXCHANGE_TIMEOUT_MS = 20_000;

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
  private readonly record: SessionRecord;
  private readonly turns: SessionTurns;
  private readonly handoff = new SessionHandoff();
  private readonly channel: SessionChannel | undefined;
  private readonly listeners = new Set<SessionExpiredListener>();
  private token: MemoryToken | undefined;
  /** The account this tab shows. The account hint can already name the one from another tab. */
  private subject: string | undefined;
  private callbackPromise: Promise<boolean> | undefined;
  private refreshPromise: Promise<string | undefined> | undefined;
  private runningLogout: RunningLogout | undefined;
  private revision = 0;
  /** Counts the sign-outs that began in this tab. */
  private clearings = 0;
  /** The newest session this tab knows. */
  private generation = 0;

  public constructor(
    config: BrowserSessionClientConfig,
    environment: BrowserSessionEnvironment = browserSessionEnvironment(),
  ) {
    this.oidc = new OidcClient(config, environment);
    this.environment = environment;
    this.sessionBaseUrl = `${requiredUrl(config.apiBaseUrl, 'API base URL').replace(/\/+$/u, '')}${BROWSER_SESSION_PATH}`;
    this.refreshLeewayMs = refreshLeewayMs(config.refreshLeewaySeconds);
    const prefix = this.oidc.storageKeyPrefix;
    this.record = new SessionRecord(environment.localStorage, prefix);
    this.turns = new SessionTurns(environment.locks, `${prefix}:refresh`);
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
    return this.record.account();
  }

  /** `options` carries UI state and the registration entry, see {@link LoginOptions}. */
  public login(options: LoginOptions = {}): Promise<void> {
    return this.oidc.login(options);
  }

  /**
   * Returns one shared promise so repeated effects cannot redeem a code twice. It waits up to 45 seconds
   * for another tab that refreshes or signs out, so the late answer to that tab cannot delete the new
   * session cookie. When that tab still did not finish, for example because the browser froze it, the
   * sign-in goes on without the wait. The exchange itself lasts 20 seconds at most.
   */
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
   * It rejects also when another tab called only `clearSession()` meanwhile. The tabs then have no token,
   * but the backend session can go on. It succeeds without its own answer only when another tab learned from
   * the backend that the session ended.
   *
   * When somebody signed in before the logout was done, it resolves `false` and the new session stays.
   * `onSignedOut` does not run then. For another account `account_changed` already told the listeners.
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
    const exchange = () =>
      withAbort(EXCHANGE_TIMEOUT_MS, (signal) => this.exchange(callback, signal));
    const turn = await this.turns.takeWithin(LOGOUT_TIMEOUT_MS, exchange);
    if (!turn.granted) await exchange();
    return true;
  }

  private async exchange(callback: object, signal: AbortSignal): Promise<void> {
    const { clearings } = this;
    let response: Response;
    try {
      response = await this.post('exchange', callback, signal);
    } catch {
      throw new OidcError('token_exchange_failed');
    }
    if (!response.ok) {
      throw new OidcError('token_exchange_failed', { status: response.status });
    }
    const session = await readIssuedSession(response).catch((error: unknown) => {
      throw signal.aborted ? new OidcError('token_exchange_failed') : error;
    });
    if (this.clearings !== clearings) return;
    this.accept(session, { newSignIn: true });
    this.oidc.confirmFreshLogin();
  }

  private async endSession(subject: string | undefined, options: LogoutOptions): Promise<boolean> {
    this.oidc.requireFreshLogin();
    const endedBefore = this.record.ended();
    const isEnded = () => this.record.ended() > endedBefore;
    const answer = await requestLogout({
      send: (signal) => this.post('logout', undefined, signal),
      now: () => this.environment.now(),
      takeWithin: (milliseconds, work) => this.turns.takeWithin(milliseconds, work),
      replaced: () => this.replaced(subject) || (isEnded() && this.account() !== undefined),
      endedElsewhere: isEnded,
      end: () => {
        this.generation = this.record.countEnded();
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
    const generation = this.record.generation();
    return this.turns.take(() => this.refreshUnlessSettled(requestedAt, generation));
  }

  /** Skips the request when another tab refreshed or signed out while this one waited. */
  private async refreshUnlessSettled(
    requestedAt: number,
    generation: number,
  ): Promise<string | undefined> {
    if (this.revision === requestedAt && this.record.generation() !== generation) {
      await this.handoff.next();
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
    try {
      return await withAbort(REFRESH_TIMEOUT_MS, (signal) => this.refresh(signal));
    } catch (error) {
      return this.unexpiredTokenOr(error);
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
        this.generation = this.record.countEnded();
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
    this.generation = this.record.countIssued();
    const hint = this.account();
    if (options.newSignIn || hint?.subject !== session.subject) {
      this.record.setAccount({ subject: session.subject, signedInAt: this.environment.now() });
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
    if (message === undefined || this.isOutdated(message)) {
      return;
    }
    this.generation = message.generation ?? this.record.generation();
    if (message.type === 'session') {
      const accountChanged = this.remember(message);
      this.handoff.arrived();
      if (accountChanged) {
        this.notify(sessionExpiredEvent('account_changed'));
      }
      return;
    }
    this.revision += 1;
    this.token = undefined;
    this.subject = undefined;
    this.handoff.arrived();
    this.notify(signedOutEvent(message));
  }

  /** A message can arrive after the tab already holds a newer session. */
  private isOutdated({ generation }: SessionMessage): boolean {
    return (
      generation !== undefined && generation < Math.min(this.generation, this.record.generation())
    );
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
    this.clearings += 1;
    this.revision += 1;
    this.token = undefined;
    this.subject = undefined;
    this.record.removeAccount();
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
    const generation = Math.max(this.generation, this.record.generation());
    this.channel?.postMessage({ ...message, generation });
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
