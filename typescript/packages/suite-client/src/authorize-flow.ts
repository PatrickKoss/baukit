import { ignoreFailure } from '@baukit/async';
import { SuiteFlowError, type AuthorizationPreview } from './api.js';
import {
  SuiteAuthorizeMachine,
  suiteAuthorizationReturnPath,
  switchSuiteAccount,
  type AuthorizeState,
  type parseSuiteAuthorizeQuery,
} from './authorize.js';
import { suiteFailure } from './failure.js';
import type { SuiteRuntime } from './runtime.js';
import { Snapshot } from './snapshot.js';

/** How the product signs in. Reject when a sign-in fails or the user cancels it. */
export interface SuiteAuthorizeAuth {
  /** Signs in and comes back to `returnPath`. */
  readonly signIn: (returnPath: string) => Promise<void>;
  /** Signs out without leaving the page, so that the next sign-in asks for an account. */
  readonly signOut: (returnPath: string) => Promise<void>;
  /** The name of the signed-in account for the consent text. */
  readonly displayName: () => Promise<string | null>;
}

export interface SuiteAuthorizeSnapshot {
  readonly state: AuthorizeState;
  /** Stays after the consent, so the page can show it while it submits and after a failure. */
  readonly preview: AuthorizationPreview | null;
  /** `null` until it is loaded, and when it could not be loaded. */
  readonly displayName: string | null;
  readonly switching: boolean;
}

export interface SuiteAuthorizeFlowOptions {
  readonly runtime: Pick<SuiteRuntime, 'client' | 'platform' | 'loginClaims' | 'navigate'>;
  readonly input: ReturnType<typeof parseSuiteAuthorizeQuery>;
  readonly framed: boolean;
  readonly signedIn: boolean;
  readonly auth: SuiteAuthorizeAuth;
}

const INVALID_INPUT = { client: '', state: '', codeChallenge: '' };

/** Runs one `SuiteAuthorizeMachine` and the sign-in, name and redirect around it. */
export class SuiteAuthorizeFlow {
  readonly #machine: SuiteAuthorizeMachine;
  readonly #returnPath: string;
  readonly #snapshot = new Snapshot<SuiteAuthorizeSnapshot>({
    state: { type: 'loading' },
    preview: null,
    displayName: null,
    switching: false,
  });
  #loading: Promise<AuthorizeState> | undefined;
  #loaded = false;
  #active = false;

  public readonly getSnapshot = this.#snapshot.get;
  public readonly subscribe = this.#snapshot.subscribe;

  public constructor(private readonly options: SuiteAuthorizeFlowOptions) {
    const { runtime, framed, signedIn } = options;
    const input = options.input ?? INVALID_INPUT;
    this.#returnPath = suiteAuthorizationReturnPath(input);
    this.#machine = new SuiteAuthorizeMachine(runtime.client, input, {
      web: runtime.platform === 'web',
      framed,
      signedIn,
    });
  }

  /** Returns a function that stops the flow. A stopped flow starts no sign-in and no redirect. */
  public start(): () => void {
    this.#active = true;
    this.#loading ??= this.#machine.load();
    void this.#settle(this.#loading);
    return () => {
      this.#active = false;
    };
  }

  /**
   * Whether the page keeps this flow when its session ends. An erased profile ends the session
   * before the page gets the answer, and only the user may start the next sign-in.
   */
  public outlivesSession(): boolean {
    if (!this.options.signedIn) return false;
    const { state } = this.#snapshot.get();
    if (state.type === 'failed') return state.code === 'profile_erased';
    return state.type === 'loading' || state.type === 'submitting';
  }

  /** In the `redirect` state this follows the same URL again. */
  public readonly approve = (): Promise<void> => this.#submit(() => this.#machine.approve());

  /** Does nothing in the `redirect` state, whose URL can carry an approval. */
  public readonly deny = async (): Promise<void> => {
    if (this.#machine.state.type !== 'redirect') await this.#submit(() => this.#machine.deny());
  };

  /** Finishes also when the sign-out unmounts the page. */
  public readonly switchAccount = async (): Promise<void> => {
    const { input, auth, runtime } = this.options;
    if (input === null || this.#snapshot.get().switching) return;
    this.#snapshot.update({ switching: true });
    try {
      runtime.loginClaims.claim(this.#returnPath);
      await switchSuiteAccount(input, { logout: auth.signOut, login: auth.signIn });
      this.#snapshot.update({ switching: false });
    } catch (error) {
      this.#snapshot.update({
        switching: false,
        state: { type: 'failed', ...suiteFailure(error) },
      });
    }
  };

  /** Allows another automatic sign-in for this request. */
  public allowLogin(): void {
    this.options.runtime.loginClaims.clear(this.#returnPath);
  }

  async #settle(loading: Promise<AuthorizeState>): Promise<void> {
    const state = await loading;
    if (!this.#active || this.#loaded) return;
    this.#loaded = true;
    try {
      if (this.options.signedIn) this.allowLogin();
      this.#accept(state);
      if (state.type === 'login') await this.#signIn();
      if ('preview' in state) await this.#loadDisplayName();
    } catch (error) {
      this.#snapshot.update({ state: { type: 'failed', ...suiteFailure(error) } });
    }
  }

  async #signIn(): Promise<void> {
    if (!this.options.runtime.loginClaims.claim(this.#returnPath))
      throw new SuiteFlowError('unauthenticated');
    await this.options.auth.signIn(this.#returnPath);
  }

  async #loadDisplayName(): Promise<void> {
    const displayName = await ignoreFailure(
      this.options.auth.displayName(),
      'the page can ask for consent without the account name',
    );
    this.#snapshot.update({ displayName: displayName ?? null });
  }

  async #submit(operation: () => Promise<AuthorizeState>): Promise<void> {
    const pending = operation();
    this.#snapshot.update({ state: this.#machine.state });
    this.#accept(await pending);
  }

  #accept(state: AuthorizeState): void {
    this.#snapshot.update({ state, ...('preview' in state ? { preview: state.preview } : {}) });
    if (state.type === 'redirect' && this.#active) this.options.runtime.navigate(state.url);
  }
}
