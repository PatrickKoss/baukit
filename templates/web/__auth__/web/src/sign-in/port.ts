import type { SignInSession } from '@baukit/api-runtime';
import type {
  BrowserLoginOptions,
  ClearSessionOptions,
  LogoutOptions,
  SessionExpiredEvent,
} from '@baukit/auth-web';

export type { SignInSession } from '@baukit/api-runtime';

/** The only sign-in surface the app uses. `src/auth.ts` picks the adapter behind it. */
export interface SignInPort {
  readonly providerLabel: string;
  readonly hasSession: () => boolean;
  /** Whether `handleCallback` finishes a sign-in, which can take over a minute. Read it before that call. */
  readonly hasCallback: () => boolean;
  /** Whether `handleCallback` opens the registration form instead. Only while `hasCallback` is true. */
  readonly opensRegistration: () => boolean;
  readonly handleCallback: () => Promise<boolean>;
  /**
   * `entry: 'register'` opens the registration form. The vendor SDKs open their sign-in page for both, and
   * they ignore `returnRoute` and `freshLogin`.
   */
  readonly signIn: (
    options?: Pick<BrowserLoginOptions, 'entry' | 'freshLogin' | 'returnRoute'>,
  ) => Promise<void>;
  /** Returns the `returnRoute` of a finished sign-in once. Open it only through `parseHeldPage`. */
  readonly takeReturnRoute?: () => string | undefined;
  /** Rejects while the account is still signed in. Close its local data in `onSignedOut`, not before. */
  readonly signOut: (
    options?: Pick<LogoutOptions, 'endIdpSession' | 'onSignedOut' | 'thenLogin'>,
  ) => Promise<boolean>;
  readonly accessToken: (options?: {
    readonly forceRefresh?: boolean;
  }) => Promise<string | undefined>;
  readonly session: () => Promise<SignInSession | undefined>;
  readonly subscribeSessionExpired: (listener: (event: SessionExpiredEvent) => void) => () => void;
  /**
   * Tells once about each distinct failure that the client hides behind its retries and that neither the
   * network nor a sign-out explains. The error holds no message of the provider.
   */
  readonly subscribeFailure?: (listener: (failure: Error) => void) => () => void;
  readonly clearSession: (options?: ClearSessionOptions) => void;
}
