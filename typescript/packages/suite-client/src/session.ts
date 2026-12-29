import { isNonEmptyString } from '@baukit/type-guards';
import {
  OAuthSessionCoordinator,
  type OAuthSessionCoordinatorOptions,
  type OAuthSessionOutcome,
} from '@baukit/integrations-client';
import type { SuiteClient } from './api.js';
import { SuiteFlowError, type SuiteLink, type SuiteRequestOptions } from './api.js';
import { SUITE_CONNECT_LIMIT_MS } from './connect-limit.js';
import {
  checkedAuthorizeUrl,
  suiteReturnUrl,
  suiteReturnValidator,
  type SuiteAuthorizeUrlPolicy,
  type SuiteReturnPolicy,
} from './urls.js';

export type SuiteConnectionResult =
  | { readonly type: 'connected'; readonly requestId: string; readonly link: SuiteLink }
  | { readonly type: 'denied' }
  | {
      readonly type: 'cancelled';
      /** The attempt ended before the sign-in opened, so the user cancelled nothing. */
      readonly dropped?: true;
    };
export interface SuiteConnectOptions {
  /**
   * Drops the connect while it is prepared, for example when the user leaves the screen. It has no
   * effect once the browser or the sign-in window opened.
   */
  readonly signal?: AbortSignal | undefined;
}
export interface SuiteSessionOptions extends SuiteReturnPolicy {
  readonly client: SuiteClient;
  readonly coordinator: Omit<OAuthSessionCoordinatorOptions, 'validateReturnUrl' | 'timeoutMs'>;
  /** The server's authorize URL must be https and, when listed, on one of these origins. */
  readonly authorizeUrlPolicy?: SuiteAuthorizeUrlPolicy;
}
/** One instance per signed-in session. Share it between native and redirect handlers. */
export class SuiteSession {
  readonly #coordinator: OAuthSessionCoordinator;
  #nativeConnection: Promise<SuiteConnectionResult> | undefined;
  #redirect: { readonly url: string; readonly result: Promise<SuiteConnectionResult> } | undefined;
  #nativeReturn: string | undefined;
  #nativeOpen = false;
  readonly #attempts = new Set<AbortController>();
  public constructor(private readonly options: SuiteSessionOptions) {
    const native = options.coordinator.native;
    this.#coordinator = new OAuthSessionCoordinator({
      ...options.coordinator,
      ...(native === undefined
        ? {}
        : {
            native: {
              run: async (input) => {
                this.#nativeOpen = true;
                const result = await native.run(input);
                if (result.type === 'success') this.#nativeReturn = result.returnUrl;
                return result;
              },
              cancel: () => {
                native.cancel();
              },
            },
          }),
      timeoutMs: SUITE_CONNECT_LIMIT_MS,
      validateReturnUrl: suiteReturnValidator(options),
    });
  }
  /**
   * Counts as a press: its requests go out although network failures hold the origin. Call it only for
   * a person who pressed a button, never on a timer or an app resume. A second call after a failure is
   * safe, because the server drops the older open request for the same app.
   */
  public connect(
    peerApp: string,
    { signal }: SuiteConnectOptions = {},
  ): Promise<SuiteConnectionResult> {
    if (this.#nativeConnection !== undefined) return this.#nativeConnection;
    const attempt = new AbortController();
    if (signal?.aborted === true) attempt.abort();
    const drop = () => {
      this.#drop(attempt);
    };
    signal?.addEventListener('abort', drop);
    this.#attempts.add(attempt);
    this.#redirect = undefined;
    this.#nativeReturn = undefined;
    this.#nativeOpen = false;
    const client = this.options.client.forPress();
    const operation = this.#coordinator
      .authorize({
        platform: this.options.platform,
        returnUrl: suiteReturnUrl(this.options),
        signal: attempt.signal,
        createAuthorizationUrl: async ({ returnUrl, stateNonce }) =>
          checkedAuthorizeUrl(
            (await client.start({ peerApp, returnUrl, stateNonce })).authorizeUrl,
            this.options.authorizeUrlPolicy,
          ),
      })
      .finally(() => {
        signal?.removeEventListener('abort', drop);
        this.#attempts.delete(attempt);
      })
      .then((outcome) => this.complete(outcome, { passNetworkHold: true }));
    if (this.options.platform === 'web') return operation;
    const result = operation.finally(() => {
      if (this.#nativeReturn !== undefined) this.#redirect = { url: this.#nativeReturn, result };
      if (this.#nativeConnection === result) this.#nativeConnection = undefined;
    });
    this.#nativeConnection = result;
    return result;
  }
  /** Drops every connect whose sign-in has not opened. `SuiteRuntime.deactivate` calls it. */
  public dropPreparing(): void {
    for (const attempt of this.#attempts) this.#drop(attempt);
  }
  /** Pass `passNetworkHold: true` when a person pressed a button for it. */
  public handleRedirect(
    url: string,
    options?: SuiteRequestOptions,
  ): Promise<SuiteConnectionResult> {
    if (this.#nativeConnection !== undefined) return this.#nativeConnection;
    if (this.#redirect?.url === url) return this.#redirect.result;
    const result = this.#coordinator
      .handleRedirect(url)
      .then((outcome) => this.complete(outcome, options));
    this.#redirect = { url, result };
    return result;
  }
  #drop(attempt: AbortController): void {
    attempt.abort();
    if (!this.#nativeOpen) this.#nativeConnection = undefined;
  }
  private async complete(
    outcome: OAuthSessionOutcome,
    options?: SuiteRequestOptions,
  ): Promise<SuiteConnectionResult> {
    if (outcome.type === 'cancelled') return outcome;
    if (outcome.type !== 'success') throw new SuiteFlowError('suite_code_invalid');
    const params = outcome.callbackParams;
    if (params['status'] === 'denied') return { type: 'denied' };
    if (params['status'] === 'failed')
      throw new SuiteFlowError(params['code'] ?? 'suite_code_invalid');
    const requestId = params['request'];
    const code = params['code'];
    if (
      !isNonEmptyString(requestId) ||
      !isNonEmptyString(code) ||
      isNonEmptyString(params['status'])
    )
      throw new SuiteFlowError('suite_code_invalid');
    return {
      type: 'connected',
      requestId,
      link: await this.options.client.complete(requestId, code, options),
    };
  }
}
