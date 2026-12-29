import { ignoreFailure, withTimeLimit } from '@baukit/async';

import type { BrowserSessionEnvironment } from './browser-session-support.js';
import type { LoginOptions } from './login-options.js';
import { randomUrlSafe } from './oidc-helpers.js';
import { withAbort } from './session-turns.js';

/** The longest that a sign-in waits for the backend to take the page. */
export const HOLD_TIMEOUT_MS = 2000;
const RETURN_KEY_BYTES = 32;
const RETURN_KEY = /^[\w-]{43}$/u;
const MAX_ROUTE_LENGTH = 1024;

export function isReturnKey(value: unknown): value is string {
  return typeof value === 'string' && RETURN_KEY.test(value);
}

/** The page that an exchange answer brings back. An answer of an older backend has none. */
export function readReturnRoute(value: unknown): string | undefined {
  return typeof value === 'string' && value !== '' && value.length <= MAX_ROUTE_LENGTH
    ? value
    : undefined;
}

export interface BrowserLoginOptions extends Omit<LoginOptions, 'returnKey'> {
  /**
   * A page whose address holds a secret, such as `/invite/<code>`. The backend keeps it in an encrypted
   * cookie during the sign-in, and `takeReturnRoute()` returns it afterwards. The browser stores only a
   * random key. Keep every other page with `createSignInReturn` of `@baukit/navigation`.
   *
   * Leave it out on the start page: a sign-in that the person stopped before can then still bring its
   * page back. `null` forgets that page, so pass it when the person signs in from another page.
   */
  readonly returnRoute?: string | null;
}

export interface HeldReturnPage {
  readonly returnKey: string;
  readonly route: string;
}

export interface ReturnPageBackend {
  /** Resolves whether the backend took the page. */
  readonly holdReturnPage: (page: HeldReturnPage, signal: AbortSignal) => Promise<boolean>;
}

/** Carries a page with a secret through the sign-in. Without the backend the start page opens. */
export class ReturnPage {
  private route: string | undefined;

  public constructor(
    private readonly backend: ReturnPageBackend,
    private readonly browser: Pick<BrowserSessionEnvironment, 'crypto' | 'sessionStorage'>,
    private readonly storageKey: string,
  ) {}

  /** Hands the page to the backend and returns the options that the tab may store. */
  public async loginOptions({
    returnRoute,
    ...options
  }: BrowserLoginOptions): Promise<LoginOptions> {
    this.route = undefined;
    const returnKey = returnRoute === undefined ? this.lastKey() : await this.hold(returnRoute);
    return returnKey === undefined ? options : { ...options, returnKey };
  }

  /** Takes the page of a finished sign-in into memory. */
  public arrive(route: string | undefined): void {
    this.route = route;
  }

  /** Returns the page once. */
  public take(): string | undefined {
    const { route } = this;
    this.route = undefined;
    return route;
  }

  /** Forgets the key of the last sign-in, and for another account also its page. */
  public forgetSignIn({ isOtherAccount }: { readonly isOtherAccount: boolean }): void {
    this.forgetKey();
    if (isOtherAccount) this.forgetRoute();
  }

  /** Forgets the page of a finished sign-in that the app did not take. */
  public forgetRoute(): void {
    this.route = undefined;
  }

  public clear(): void {
    this.forgetRoute();
    this.forgetKey();
  }

  private forgetKey(): void {
    this.browser.sessionStorage.removeItem(this.storageKey);
  }

  private lastKey(): string | undefined {
    const key = this.browser.sessionStorage.getItem(this.storageKey);
    return isReturnKey(key) ? key : undefined;
  }

  private async hold(route: string | null): Promise<string | undefined> {
    this.forgetKey();
    if (route === null) return undefined;
    const returnKey = randomUrlSafe(this.browser.crypto, RETURN_KEY_BYTES);
    const request = withAbort(HOLD_TIMEOUT_MS, (signal) =>
      withTimeLimit(this.backend.holdReturnPage({ returnKey, route }, signal), HOLD_TIMEOUT_MS),
    );
    const isHeld = await ignoreFailure(request, 'the start page opens after the sign-in instead');
    if (isHeld !== true) return undefined;
    this.browser.sessionStorage.setItem(this.storageKey, returnKey);
    return returnKey;
  }
}
