import { ignoreFailure } from '@baukit/async';
import { SuiteFlowError, type AuthorizationPreview, type SuiteRequestOptions } from './api.js';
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

const INITIAL: SuiteAuthorizeSnapshot = {
  state: { type: 'loading' },
  preview: null,
  displayName: null,
  switching: false,
};
const INVALID_INPUT = { client: '', state: '', codeChallenge: '' };

/** Runs one `SuiteAuthorizeMachine` and the sign-in, name and redirect around it. */
export class SuiteAuthorizeFlow {
  #machine: SuiteAuthorizeMachine;
  readonly #returnPath: string;
  readonly #snapshot = new Snapshot<SuiteAuthorizeSnapshot>(INITIAL);
  #active = false;

  public readonly getSnapshot = this.#snapshot.get;
  public readonly subscribe = this.#snapshot.subscribe;

  public constructor(private readonly options: SuiteAuthorizeFlowOptions) {
    this.#returnPath = suiteAuthorizationReturnPath(options.input ?? INVALID_INPUT);
    this.#machine = this.#createMachine();
  }

  /** After `stop` the request starts over. */
  public start(options?: SuiteRequestOptions): void {
    if (this.#active) return;
    this.#active = true;
    if (this.#machine.state.type === 'ended') {
      this.#machine = this.#createMachine();
      this.#snapshot.update(INITIAL);
    }
    void this.#load(this.#machine, options);
  }

  /** A stopped flow sends nothing and starts no redirect. Only an account switch goes on. */
  public stop(): void {
    this.#active = false;
    this.#machine.end();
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
  public readonly approve = (): Promise<void> => this.#submit('approve');

  /** Does nothing in the `redirect` state, whose URL can carry an approval. */
  public readonly deny = async (): Promise<void> => {
    if (this.#machine.state.type !== 'redirect') await this.#submit('deny');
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

  #createMachine(): SuiteAuthorizeMachine {
    const { runtime, input, framed, signedIn } = this.options;
    return new SuiteAuthorizeMachine(runtime.client, input ?? INVALID_INPUT, {
      web: runtime.platform === 'web',
      framed,
      signedIn,
    });
  }

  async #load(machine: SuiteAuthorizeMachine, options?: SuiteRequestOptions): Promise<void> {
    const state = await machine.load(options);
    if (!this.#active || machine !== this.#machine) return;
    try {
      if (this.options.signedIn) this.allowLogin();
      this.#accept(machine);
      if (state.type === 'login') await this.#signIn();
      if ('preview' in state) await this.#loadDisplayName(machine);
    } catch (error) {
      this.#snapshot.update({ state: { type: 'failed', ...suiteFailure(error) } });
    }
  }

  async #signIn(): Promise<void> {
    if (!this.options.runtime.loginClaims.claim(this.#returnPath))
      throw new SuiteFlowError('unauthenticated');
    await this.options.auth.signIn(this.#returnPath);
  }

  async #loadDisplayName(machine: SuiteAuthorizeMachine): Promise<void> {
    const displayName = await ignoreFailure(
      this.options.auth.displayName(),
      'the page can ask for consent without the account name',
    );
    const isCurrent = await ignoreFailure(
      this.options.runtime.client.isCurrentIdentity(),
      'the page can ask for consent without the account name',
    );
    if (isCurrent === false) machine.end();
    if (machine !== this.#machine) return;
    if (machine.state.type === 'ended') this.#accept(machine);
    else if (isCurrent === true) this.#snapshot.update({ displayName: displayName ?? null });
  }

  async #submit(answer: 'approve' | 'deny'): Promise<void> {
    const machine = this.#machine;
    const pending = machine[answer]();
    this.#snapshot.update({ state: machine.state });
    await pending;
    if (machine === this.#machine) this.#accept(machine);
  }

  #accept(machine: SuiteAuthorizeMachine): void {
    const { state } = machine;
    this.#snapshot.update({
      state,
      ...('preview' in state ? { preview: state.preview } : {}),
      ...(state.type === 'ended' ? { preview: null, displayName: null } : {}),
    });
    if (state.type === 'redirect') this.options.runtime.navigate(state.url);
  }
}
