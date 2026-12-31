import { SuiteFlowError, type SuiteRequestOptions } from './api.js';
import type { SuiteAuthorizeAuth } from './authorize-flow.js';
import { suiteFailure, type SuiteFailure } from './failure.js';
import { SuiteLinkedMachine, type LinkedState } from './linked.js';
import type { SuiteRuntime } from './runtime.js';
import { Snapshot } from './snapshot.js';

/** `failed` means that the sign-in failed. A failed connection arrives as a notice. */
export type SuiteLinkedState = LinkedState | ({ readonly type: 'failed' } & SuiteFailure);

export interface SuiteLinkedFlowOptions {
  readonly runtime: SuiteRuntime;
  readonly url: string;
  readonly signedIn: boolean;
  readonly auth: Pick<SuiteAuthorizeAuth, 'signIn'>;
  readonly onConnectedApps: (noticeToken: string | undefined) => void;
}

function replaceHistory(path: string): void {
  globalThis.history.replaceState(globalThis.history.state, '', path);
}

/** Runs one `SuiteLinkedMachine` and the sign-in and navigation around it. */
export class SuiteLinkedFlow {
  readonly #snapshot = new Snapshot<{ readonly state: SuiteLinkedState }>({
    state: { type: 'restoring' },
  });
  readonly #loginRequest: string;
  #machine: SuiteLinkedMachine | undefined;
  #active = false;
  #settled = false;

  public constructor(private readonly options: SuiteLinkedFlowOptions) {
    const state = new URL(options.url).searchParams.get('state') ?? '';
    this.#loginRequest = `/suite/linked?state=${encodeURIComponent(state)}`;
  }

  public readonly getSnapshot = this.#snapshot.get;
  public readonly subscribe = this.#snapshot.subscribe;

  /** Returns a function that stops the flow. A stopped flow starts no sign-in and no navigation. */
  public start(restoring: boolean, options?: SuiteRequestOptions): () => void {
    const { runtime, url, signedIn } = this.options;
    this.#active = true;
    this.#machine ??= new SuiteLinkedMachine({
      platform: runtime.platform,
      originalUrl: url,
      session: runtime.session,
      navigation: runtime.navigation,
      scrubHistory: runtime.platform === 'web' ? replaceHistory : () => undefined,
      refresh: runtime.store.load,
    });
    if (!restoring) void this.#settle(this.#machine.restore(false, signedIn, options));
    return () => {
      this.#active = false;
    };
  }

  /** Allows another automatic sign-in for this callback. */
  public allowLogin(): void {
    this.options.runtime.loginClaims.clear(this.#loginRequest);
  }

  async #settle(restored: Promise<LinkedState>): Promise<void> {
    const state = await restored;
    if (!this.#active || this.#settled) return;
    this.#settled = true;
    this.#snapshot.update({ state });
    try {
      if (state.type === 'login') await this.#signIn(state.returnPath);
      if (state.type === 'connected_apps') {
        this.allowLogin();
        this.options.onConnectedApps(state.noticeToken);
      }
    } catch (error) {
      this.#snapshot.update({ state: { type: 'failed', ...suiteFailure(error) } });
    }
  }

  async #signIn(returnPath: string): Promise<void> {
    if (!this.options.runtime.loginClaims.claim(this.#loginRequest))
      throw new SuiteFlowError('unauthenticated');
    await this.options.auth.signIn(returnPath);
  }
}
