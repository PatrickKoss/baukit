import { ignoreFailure } from '@baukit/async';
import type { SuiteRequestOptions } from './api.js';
import { suiteFailure } from './failure.js';
import type { SuiteSession } from './session.js';
import type { SuiteNavigationStore } from './navigation.js';
const LINKED_PATH = '/suite/linked';
export type LinkedState =
  | { readonly type: 'restoring' | 'completing' }
  | { readonly type: 'login'; readonly returnPath: string }
  | { readonly type: 'connected_apps'; readonly noticeToken?: string };
export interface SuiteLinkedOptions {
  readonly platform: 'web' | 'native';
  readonly originalUrl: string;
  readonly session: SuiteSession;
  readonly navigation: SuiteNavigationStore;
  readonly scrubHistory: (path: string) => void;
  /** A rejection keeps the completion notice; the link already exists. */
  readonly refresh: (options?: SuiteRequestOptions) => Promise<void>;
}
/** Retains the callback in memory while removing codes from browser history. */
export class SuiteLinkedMachine {
  #state: LinkedState = { type: 'restoring' };
  #operation: Promise<LinkedState> | undefined;
  public constructor(private readonly options: SuiteLinkedOptions) {
    options.scrubHistory(LINKED_PATH);
  }
  public get state(): LinkedState {
    return this.#state;
  }
  /** Pass `passNetworkHold: true` when a person pressed a button for it. */
  public async restore(
    restoring: boolean,
    signedIn: boolean,
    options?: SuiteRequestOptions,
  ): Promise<LinkedState> {
    if (restoring) return this.#state;
    if (!signedIn) {
      this.#state = {
        type: 'login',
        returnPath: this.returnPath(),
      };
      return this.#state;
    }
    this.#operation ??= this.complete(options);
    return this.#operation;
  }
  /** A web sign-in leaves the page, so its return path is stored and must not hold the one-time code. */
  private returnPath(): string {
    if (this.options.platform === 'web') return LINKED_PATH;
    return `${LINKED_PATH}${new URL(this.options.originalUrl).search}`;
  }
  private async complete(options?: SuiteRequestOptions): Promise<LinkedState> {
    this.#state = { type: 'completing' };
    try {
      const result = await this.options.session.handleRedirect(this.options.originalUrl, options);
      await ignoreFailure(this.options.refresh(options), 'the connection is stored already');
      this.#state = {
        type: 'connected_apps',
        ...(result.type === 'connected'
          ? { noticeToken: this.options.navigation.createSuiteConnectionNotice(result.requestId) }
          : {}),
      };
    } catch (error) {
      const { code, details } = suiteFailure(error);
      this.#state = {
        type: 'connected_apps',
        noticeToken: this.options.navigation.createSuiteErrorNotice(code, details),
      };
    }
    return this.#state;
  }
}
