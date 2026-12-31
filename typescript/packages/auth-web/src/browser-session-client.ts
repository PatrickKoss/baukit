import {
  browserSessionEnvironment,
  isOtherSubject,
  readSessionMessage,
  type AccountHint,
  type BrowserSessionClientConfig,
  type BrowserSessionEnvironment,
  type IssuedSession,
  type MemoryToken,
  type SessionChannel,
  type SessionMessage,
  type SignedOutMessage,
  type SignedOutReason,
  signedOutEvent,
  signedOutMessage,
} from './browser-session-support.js';
import { FailureReports } from '@baukit/api-runtime/failure-reports';
import { ErasureReports } from './erasure-reports.js';
import {
  LOGOUT_TIMEOUT_MS,
  logoutTransport,
  removeErasedCookie,
  requestLogout,
  type LogoutTransport,
} from './logout-request.js';
import { isFreshToken, localSession, memoryToken, unexpiredTokenOr } from './memory-token.js';
import { OidcClient, type AuthorizationCallback } from './oidc-client.js';
import { OidcError } from '@baukit/api-runtime/oidc-error';
import { ProviderSignOut } from './provider-sign-out.js';
import { continueSignInOrThrow } from './repeated-sign-in.js';
import { refreshLeewayMs } from './refresh-leeway.js';
import { ReturnPage, type BrowserLoginOptions } from './return-page.js';
import { RunningLogouts } from './running-logouts.js';
import { SessionBackend } from './session-backend.js';
import { SessionDoubt } from './session-doubt.js';
import { SessionHandoff } from './session-handoff.js';
import { SessionOrder } from './session-order.js';
import { SessionRecord } from './session-record.js';
import { readLogoutAnswer } from './session-response.js';
import {
  sessionExpiredEvent,
  SessionListeners,
  type ClearSessionOptions,
  type ErasedProfile,
  type LogoutOptions,
  type SessionExpiredListener,
} from './session-events.js';
import { SessionTurns } from './session-turns.js';
import { UnfinishedSignIn } from './unfinished-sign-in.js';

/**
 * Browser sign-in against the product backend's `/auth/session` routes. The backend holds the refresh token
 * behind an HttpOnly cookie; the access token lives only in this object's memory.
 */
export class BrowserSessionClient {
  private readonly oidc: OidcClient;
  private readonly environment: BrowserSessionEnvironment;
  private readonly providerSignOut: ProviderSignOut;
  private readonly backend: SessionBackend;
  private readonly refreshLeewayMs: number;
  private readonly record: SessionRecord;
  private readonly order: SessionOrder;
  private readonly unfinished: UnfinishedSignIn;
  private readonly returnPage: ReturnPage;
  private readonly turns: SessionTurns;
  private readonly logoutTransport: LogoutTransport;
  private readonly doubt = new SessionDoubt();
  private readonly handoff = new SessionHandoff();
  private readonly channel: SessionChannel | undefined;
  private readonly listeners = new SessionListeners();
  private readonly logouts = new RunningLogouts({
    replaced: (subject) => this.replaced(subject),
    hasSession: () => this.hasSession(),
  });
  private readonly erasures: ErasureReports;
  private token: MemoryToken | undefined;
  /** The account this tab shows. The account hint can already name the one from another tab. */
  private subject: string | undefined;
  private callbackPromise: Promise<boolean> | undefined;
  private refreshPromise: Promise<string | undefined> | undefined;
  private revision = 0;
  /** Counts the sign-outs that began in this tab. */
  private clearings = 0;
  private readonly failures = new FailureReports();
  /**
   * Tells once about each distinct answer of the wrong shape and each 4xx that ended a refresh, a code
   * exchange, a sign-out or the provider discovery. A missing network, an outage, an HTML page with the status
   * 200 and the end of a session are never told.
   */
  public readonly subscribeFailure = this.failures.subscribe;

  public constructor(
    config: BrowserSessionClientConfig,
    environment: BrowserSessionEnvironment = browserSessionEnvironment(),
  ) {
    this.oidc = new OidcClient(config, environment, this.failures);
    this.environment = environment;
    this.providerSignOut = new ProviderSignOut(this.oidc, environment, config);
    this.backend = new SessionBackend(config.apiBaseUrl, environment.fetch, this.failures);
    this.refreshLeewayMs = refreshLeewayMs(config.refreshLeewaySeconds);
    const prefix = this.oidc.storageKeyPrefix;
    this.record = new SessionRecord(environment.localStorage, prefix);
    this.order = new SessionOrder(this.record);
    this.erasures = new ErasureReports(environment.localStorage, prefix);
    this.unfinished = new UnfinishedSignIn(environment.sessionStorage, prefix);
    this.returnPage = new ReturnPage(this.backend, environment, `${prefix}:return-key`);
    this.turns = new SessionTurns(environment.locks, `${prefix}:refresh`);
    this.logoutTransport = logoutTransport(this.backend, environment, this.turns);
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

  /** `options` carries UI state, the registration entry and a page to hold, see {@link BrowserLoginOptions}. */
  public async login(options: BrowserLoginOptions = {}): Promise<void> {
    this.unfinished.end();
    return this.oidc.login(await this.returnPage.loginOptions(options));
  }

  /**
   * Returns the `returnRoute` of the finished sign-in once, after `handleCallback()` resolved `true`. The
   * text comes from the backend, so open it only when `createHeldRouteGuard` accepts it.
   */
  public takeReturnRoute(): string | undefined {
    return this.returnPage.take();
  }

  /**
   * True until `handleCallback()` takes the answer of the identity provider out of the page URL. Read it
   * before that call to show that a sign-in finishes, because the call can take over a minute.
   */
  public hasCallback(): boolean {
    return this.providerSignOut.hasReturned() || this.oidc.hasCallback();
  }

  /** True while `hasCallback()` is, when `handleCallback()` opens the registration form of the provider. */
  public opensRegistration(): boolean {
    return this.providerSignOut.opensRegistration() || this.oidc.opensRegistration();
  }

  /**
   * Returns one shared promise so repeated effects cannot redeem a code twice. It waits up to 45 seconds
   * for another tab that refreshes or signs out, so the late answer to that tab cannot delete the new
   * session cookie. When that tab still did not finish, for example because the browser froze it, the
   * sign-in goes on without the wait. The exchange itself lasts 20 seconds at most.
   *
   * Resolves `false` without a callback, and when this tab called `clearSession()` before the sign-in was done.
   * Rejects with `token_exchange_failed` also on the first call after a reload that stopped a sign-in. The
   * code cannot be used again then, and the account from before can still be signed in.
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
      this.record.forgetEndedAccount();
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
    return this.listeners.add(listener);
  }

  public subscribeSessionExpired(listener: SessionExpiredListener): () => void {
    return this.onSessionExpired(listener);
  }

  /**
   * Tells which profile another tab erased when that news arrives after the next sign-in, and at the next start
   * when the page closed right after an erasure. Delete only the local data of the named profile.
   */
  public onOtherProfileErased(listener: (erased: ErasedProfile) => void): () => void {
    return this.erasures.add(listener);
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
   * during a running logout gets the result of that one, and its options do not count. Once the session
   * ended, as in `onSignedOut`, a call resolves `false` at once, unless somebody signed in again.
   *
   * It rejects also when another tab called only `clearSession()` meanwhile. The tabs then have no token, but the
   * backend session can go on. It succeeds without its own answer only when another tab learned that it ended.
   * When somebody signed in before the logout was done, it resolves `false` and the new session stays.
   * `onSignedOut` does not run then. For another account `account_changed` already told the listeners.
   */
  public logout(options: LogoutOptions = {}): Promise<boolean> {
    const { subject } = this;
    return this.logouts.run({
      subject,
      end: (onEnded) => this.endSession(subject, options, onEnded),
    });
  }

  /**
   * Clears local state in every tab at once. With the reason `profile_erased` it also asks the backend to
   * delete the session cookie, in the background and without reporting a failure.
   */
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
    if (this.providerSignOut.hasReturned()) return this.providerSignOut.resume();
    let callback: AuthorizationCallback | undefined;
    try {
      callback = this.oidc.completeCallback();
    } catch (cause) {
      return continueSignInOrThrow(this.oidc, cause);
    }
    if (callback === undefined) {
      if (this.unfinished.take()) throw new OidcError('token_exchange_failed');
      return false;
    }
    this.unfinished.begin();
    const { clearings } = this;
    const isCleared = () => this.clearings !== clearings;
    const exchange = () => this.exchange(callback, isCleared);
    const turn = await this.turns.takeWithin(LOGOUT_TIMEOUT_MS, exchange);
    return turn.granted ? turn.value && this.hasSession() : exchange();
  }

  /** Returns whether the account is signed in. A clearing in this tab stops the sign-in. */
  private async exchange(
    callback: AuthorizationCallback,
    isCleared: () => boolean,
  ): Promise<boolean> {
    if (isCleared()) return false;
    const session = await this.backend.exchange(callback, () => {
      this.unfinished.end();
    });
    if (isCleared()) return false;
    this.accept(session, { newSignIn: true });
    this.returnPage.arrive(session.returnRoute);
    this.oidc.confirmFreshLogin();
    return true;
  }

  private async endSession(
    subject: string | undefined,
    options: LogoutOptions,
    onEnded: () => void,
  ): Promise<boolean> {
    this.oidc.requireFreshLogin();
    const endedBefore = this.record.ended();
    const isEnded = () => this.record.ended() > endedBefore;
    const answer = await requestLogout({
      ...this.logoutTransport,
      replaced: () => this.replaced(subject) || (isEnded() && this.account() !== undefined),
      endedElsewhere: isEnded,
      end: () => {
        this.record.countEnded();
        this.clearSession();
      },
    });
    if (answer.status === 'replaced') return false;
    onEnded();
    await options.onSignedOut?.();
    const endSessionUrl = await readLogoutAnswer(answer.response, this.failures.report);
    return this.providerSignOut.leave(endSessionUrl, options);
  }

  /** Whether this browser holds the session of another account than `subject`. */
  private replaced(subject: string | undefined): boolean {
    return isOtherSubject(subject, this.subject, this.account()?.subject);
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
      if (current === undefined) return undefined;
      if (this.doubt.current() === undefined && this.isFresh(current)) return current.accessToken;
    }
    try {
      return await this.refresh();
    } catch (error) {
      return unexpiredTokenOr(error, this.token, this.environment.now());
    }
  }

  private async refresh(): Promise<string | undefined> {
    const { revision } = this;
    const asked = this.doubt.current();
    const account = this.record.tokenAccount();
    const session = await this.backend.refresh();
    if (this.revision !== revision) {
      return this.token?.accessToken;
    }
    const isEnded = typeof session === 'string';
    if (isEnded) this.record.countEnded();
    const newest = this.doubt.current();
    if (this.record.isCleared() || (this.account() === undefined && newest === undefined)) {
      return this.followClearing(revision);
    }
    if (isEnded) {
      const told = this.doubt.explanation(session);
      if (told !== undefined) this.endAsTold(told);
      else this.expire(session, this.record.erasedProfile(session, account));
      return undefined;
    }
    this.accept(session, { newSignIn: false });
    this.doubt.answered(asked, newest);
    return session.accessToken;
  }

  /**
   * Without an account in the storage nobody is signed in, so the answer must not bring the account back.
   * The message of the tab that cleared it says why. None comes when the person cleared the site's data,
   * and every other tab finds that out on its own.
   */
  private async followClearing(revision: number): Promise<string | undefined> {
    await this.handoff.next();
    const isDoubted = !this.record.isCleared() && this.doubt.current() !== undefined;
    if (this.revision === revision && !this.account() && !isDoubted) {
      this.clearLocal();
      this.listeners.notify(sessionExpiredEvent('signed_out'));
    }
    return this.token?.accessToken;
  }

  private accept(issued: IssuedSession, options: { readonly newSignIn: boolean }): void {
    const session = localSession(issued, this.environment.now());
    const accountChanged = this.remember(session);
    this.record.issued(session.accessToken, options);
    this.order.hold();
    const hint = this.account();
    const isHintLost = hint === undefined && this.doubt.current() !== undefined;
    this.doubt.clear();
    if (options.newSignIn || isHintLost || (hint && hint.subject !== session.subject)) {
      this.record.setAccount({ subject: session.subject, signedInAt: this.environment.now() });
    }
    this.broadcast({ type: 'session', ...session });
    if (accountChanged && !options.newSignIn) {
      this.listeners.notify(sessionExpiredEvent('account_changed'));
    }
  }

  /** Returns whether the session belongs to another account than the one before. */
  private remember(session: IssuedSession): boolean {
    const accountChanged = this.subject !== undefined && this.subject !== session.subject;
    this.revision += 1;
    this.subject = session.subject;
    this.returnPage.forgetSignIn({ isOtherAccount: accountChanged });
    this.token = memoryToken(session, this.environment.now());
    return accountChanged;
  }

  private receive(message: SessionMessage | undefined): void {
    if (message === undefined) return;
    if (this.order.isOutdated(message)) {
      if (message.type === 'signed-out' && message.erased !== undefined) {
        this.erasures.notify(message.erased);
      }
      return;
    }
    const doubt = this.order.doubt(message, this.token !== undefined);
    if (doubt !== undefined) {
      this.handoff.arrived();
      this.doubt.raise(doubt, this.refreshPromise, () =>
        this.getAccessToken({ forceRefresh: true }),
      );
      return;
    }
    if (message.generation !== undefined) this.doubt.clear();
    if (message.type === 'session') {
      this.order.hold(message.generation);
      const accountChanged = this.remember(message);
      this.handoff.arrived();
      if (accountChanged) this.listeners.notify(sessionExpiredEvent('account_changed'));
      return;
    }
    this.order.end(message.generation);
    this.doubt.clear();
    this.returnPage.forgetRoute();
    this.revision += 1;
    this.token = undefined;
    this.subject = undefined;
    this.record.forgetEndedAccount();
    this.handoff.arrived();
    this.listeners.notify(signedOutEvent(message));
  }

  private endAsTold(message: SignedOutMessage): void {
    this.clearLocal();
    this.broadcast(message);
    this.listeners.notify(signedOutEvent(message));
  }

  private expire(reason: SignedOutReason, erased?: ErasedProfile): void {
    const isReplaced = this.replaced(this.subject);
    if (reason === 'profile_erased') this.erasures.keep(erased);
    this.clearLocal();
    if (reason === 'profile_erased') {
      this.oidc.requireFreshLogin();
      void removeErasedCookie(this.logoutTransport, () => isReplaced || this.hasSession());
    }
    this.broadcast(signedOutMessage(reason, erased));
    this.listeners.notify(sessionExpiredEvent(reason, erased));
  }

  private clearLocal(): void {
    this.clearings += 1;
    this.doubt.clear();
    this.order.end();
    this.unfinished.end();
    this.returnPage.clear();
    this.revision += 1;
    this.token = undefined;
    this.subject = undefined;
    this.record.removeAccount();
    this.oidc.clearTransaction();
  }

  private broadcast(message: SessionMessage): void {
    this.channel?.postMessage({ ...message, generation: this.order.latest() });
  }

  private isFresh(token: MemoryToken): boolean {
    return isFreshToken(token, this.environment.now(), this.refreshLeewayMs);
  }
}
