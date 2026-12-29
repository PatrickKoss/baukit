import { ignoreFailure } from '@baukit/async';
import { hasErrorCode, isNonEmptyString } from '@baukit/type-guards';
import {
  SuiteFlowError,
  type AuthorizationApproval,
  type AuthorizationInput,
  type AuthorizationPreview,
  type SuiteClient,
  type SuiteRequestOptions,
} from './api.js';
import { suiteFailure, type SuiteFailure } from './failure.js';
export type AuthorizeState =
  | { readonly type: 'loading' | 'login' | 'framed' | 'web_required' | 'invalid' | 'submitting' }
  | { readonly type: 'consent' | 'hint_mismatch'; readonly preview: AuthorizationPreview }
  | { readonly type: 'redirect'; readonly url: string }
  | ({ readonly type: 'failed' } & SuiteFailure)
  /** The page closed or its account is gone. Show neither an error nor anything of that account. */
  | { readonly type: 'ended' };
export interface AuthorizeEnvironment {
  readonly web: boolean;
  readonly framed: boolean;
  readonly signedIn: boolean;
}
/**
 * Products render this state and supply their own login and account-switch UI. A machine belongs to
 * the account of its client. It ends when it finds out that this account is gone.
 */
export class SuiteAuthorizeMachine {
  #state: AuthorizeState = { type: 'loading' };
  #preview: AuthorizationPreview | undefined;
  #started = false;
  public constructor(
    private readonly client: SuiteClient,
    private readonly input: AuthorizationInput & { readonly hintDomain?: string },
    private readonly environment: AuthorizeEnvironment,
  ) {}
  public get state(): AuthorizeState {
    return this.#state;
  }
  /**
   * Call it when the page closes or another account signs in. The machine then sends nothing, drops
   * late answers and stays `ended`.
   */
  public end(): void {
    this.#preview = undefined;
    this.set({ type: 'ended' });
  }
  /** Pass `passNetworkHold: true` when a person pressed a button for it. */
  public async load(options?: SuiteRequestOptions): Promise<AuthorizeState> {
    if (this.#started || this.hasEnded()) return this.#state;
    this.#started = true;
    if (this.environment.framed) return this.set({ type: 'framed' });
    if (!this.environment.web) return this.set({ type: 'web_required' });
    if (!this.input.client || !this.input.state || !this.input.codeChallenge)
      return this.set({ type: 'invalid' });
    if (!this.environment.signedIn) return this.set({ type: 'login' });
    const state = await this.settle(async () => {
      const { client, hint, hintDomain } = this.input;
      const preview = await this.client.preview(client, hint, hintDomain, options);
      return { type: preview.hintMismatch ? 'hint_mismatch' : 'consent', preview };
    });
    if (!('preview' in state)) return state;
    this.#preview = state.preview;
    return state.type === 'consent' && state.preview.autoApprove
      ? this.authorize({ automatic: true }, options)
      : state;
  }
  /**
   * Counts as a press: the request goes out although network failures hold the origin. Call it only
   * for a person who pressed "Approve". After a lost answer a second call is safe. It gets a new code
   * for the same `state`, and the app that asked completes that `state` once.
   */
  public async approve(): Promise<AuthorizeState> {
    const state = this.#state;
    if (state.type !== 'redirect') return this.authorize({}, { passNetworkHold: true });
    return this.settle(async () => {
      if (await this.client.isCurrentIdentity()) return state;
      throw new SuiteFlowError('unauthenticated');
    });
  }
  /**
   * Counts as a press, as `approve` does. The server stores nothing for it, so a second call after a
   * failure is safe.
   */
  public async deny(): Promise<AuthorizeState> {
    if (
      !['consent', 'hint_mismatch', 'failed'].includes(this.#state.type) ||
      this.environment.framed
    )
      return this.#state;
    this.set({ type: 'submitting' });
    return this.settle(async () => {
      const { client, state } = this.input;
      const { redirectUrl } = await this.client.forPress().deny({ client, state });
      return { type: 'redirect', url: redirectUrl };
    });
  }
  private async authorize(
    approval: Pick<AuthorizationApproval, 'automatic'>,
    options?: SuiteRequestOptions,
  ): Promise<AuthorizeState> {
    if (
      this.#preview === undefined ||
      this.#preview.hintMismatch ||
      this.#state.type === 'submitting'
    )
      return this.#state;
    this.set({ type: 'submitting' });
    return this.settle(async () => {
      const { client, state, codeChallenge, hint } = this.input;
      const { redirectUrl } = await this.client.authorize(
        {
          client,
          state,
          codeChallenge,
          ...(hint === undefined ? {} : { hint }),
          ...approval,
        },
        options,
      );
      return { type: 'redirect', url: redirectUrl };
    });
  }
  private async settle(operation: () => Promise<AuthorizeState>): Promise<AuthorizeState> {
    try {
      const next = await operation();
      return this.hasEnded() ? this.#state : this.set(next);
    } catch (error) {
      if (!hasErrorCode(error, 'profile_erased') && (await this.accountIsGone())) this.end();
      return this.hasEnded() ? this.#state : this.set({ type: 'failed', ...suiteFailure(error) });
    }
  }
  private hasEnded(): boolean {
    return this.#state.type === 'ended';
  }
  private async accountIsGone(): Promise<boolean> {
    const current = await ignoreFailure(
      this.client.isCurrentIdentity(),
      'the state shows the error of the request, and the next request asks again',
    );
    return current === false;
  }
  private set(state: AuthorizeState): AuthorizeState {
    this.#state = state;
    return state;
  }
}

/** Rejects duplicate protocol values before any preview or authorization request. */
export function parseSuiteAuthorizeQuery(
  query: URLSearchParams,
): (AuthorizationInput & { readonly hintDomain?: string }) | null {
  for (const key of ['client', 'state', 'code_challenge', 'hint', 'hint_domain']) {
    if (query.getAll(key).length > 1) return null;
  }
  const client = query.get('client');
  const state = query.get('state');
  const codeChallenge = query.get('code_challenge');
  if (!isNonEmptyString(client) || !isNonEmptyString(state) || !isNonEmptyString(codeChallenge))
    return null;
  const hint = query.get('hint');
  const hintDomain = query.get('hint_domain');
  return {
    client,
    state,
    codeChallenge,
    ...(hint === null ? {} : { hint }),
    ...(hintDomain === null ? {} : { hintDomain }),
  };
}
export function suiteAuthorizationReturnPath(
  input: AuthorizationInput & { readonly hintDomain?: string },
): string {
  const query = new URLSearchParams({
    client: input.client,
    state: input.state,
    code_challenge: input.codeChallenge,
  });
  if (input.hint !== undefined) query.set('hint', input.hint);
  if (input.hintDomain !== undefined) query.set('hint_domain', input.hintDomain);
  return `/suite/authorize?${query.toString()}`;
}
/**
 * Logout must finish before login starts, so auto-approval cannot use the old session.
 * `logout` must sign out without leaving the page and make the next login force
 * re-authentication. With `@baukit/auth-web` that is
 * `BrowserSessionClient.logout({ endIdpSession: false })`.
 */
export async function switchSuiteAccount(
  input: AuthorizationInput & { readonly hintDomain?: string },
  auth: {
    readonly logout: (returnPath: string) => Promise<void>;
    readonly login: (returnPath: string) => Promise<void>;
  },
): Promise<void> {
  const path = suiteAuthorizationReturnPath(input);
  await auth.logout(path);
  await auth.login(path);
}
