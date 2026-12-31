import type {
  AuthorizationFailureReason,
  ClearSessionOptions,
  OidcSession,
  SessionExpiredEvent,
  SignInOptions,
  SignInResult,
  SignOutResult,
} from '@baukit/auth-native';
import type { PropsWithChildren, ReactNode } from 'react';

export type { SignInSession } from '@baukit/api-runtime';

/** `redirecting` means the page is leaving for the provider. The sign-in ends on the next page load. */
export type SignInOutcome = SignInResult | { readonly status: 'redirecting' };

/**
 * The web build came back from the provider, but the sign-in did not finish. An account from before is
 * still signed in, and `subscribe` already published it.
 */
export class SignInStoppedError extends Error {
  /** `refusal` says why, when it was the provider that refused. */
  public constructor(
    options?: ErrorOptions,
    public readonly refusal?: AuthorizationFailureReason,
  ) {
    super('The sign-in did not finish.', options);
    this.name = 'SignInStoppedError';
  }
}

/**
 * The browser remembers an account, but the provider gave no answer. The account is not signed out, and
 * nobody confirmed it, so there is no session. The `cause` is a `SignInStoppedError` when a sign-in
 * stopped right before.
 */
export class SessionUnconfirmedError extends Error {
  public constructor(options?: ErrorOptions) {
    super('The session could not be confirmed.', options);
    this.name = 'SessionUnconfirmedError';
  }
}

/** The calls the app makes on a sign-in adapter, whichever provider sits behind it. */
export interface SignInClient {
  readonly session: () => OidcSession | undefined;
  /** Whether `initialize` finishes a sign-in of the web build. Read it before that call. */
  readonly hasCallback?: () => boolean;
  /** Whether `initialize` opens the registration form instead. Only while `hasCallback` is true. */
  readonly opensRegistration?: () => boolean;
  /**
   * Rejects with `SignInStoppedError` when a sign-in of the web build stopped, and with
   * `SessionUnconfirmedError` when another call can still restore the session of the web build.
   */
  readonly initialize: () => Promise<OidcSession | undefined>;
  readonly subscribe: (listener: (session: OidcSession | undefined) => void) => () => void;
  readonly subscribeSessionExpired: (listener: (event: SessionExpiredEvent) => void) => () => void;
  /**
   * Tells once about each distinct failure that the client hides behind its retries and that neither the
   * network nor a sign-out explains. The error holds no message of the provider. A client without it says
   * `undefined`, so that a wrapper cannot forget to pass it on.
   */
  readonly subscribeFailure: ((listener: (failure: Error) => void) => () => void) | undefined;
  /**
   * Tells that another tab signed in another account. The session of the one before is over then.
   * `restore` loads the next one and rejects like `initialize`. Only the web build has it.
   */
  readonly subscribeNextAccount?: (
    listener: (restore: SignInClient['initialize']) => void,
  ) => () => void;
  readonly accessToken: (options?: {
    readonly forceRefresh?: boolean;
  }) => Promise<string | undefined>;
  readonly signIn: (options?: SignInOptions) => Promise<SignInOutcome>;
  readonly signOut: () => Promise<SignOutResult>;
  /**
   * Ends the session of the provider, also one that the app does not know, and opens the form of
   * `options` after that. Only the web build has it, because its page leaves for the sign-out.
   */
  readonly signOutThenSignIn?: (options: SignInOptions) => Promise<void>;
  readonly clearSession: (options?: ClearSessionOptions) => Promise<void>;
}

/** One adapter per build. `Provider` wraps the app when the SDK needs React context. */
export interface SignInAdapter {
  readonly providerLabel: string;
  readonly client: SignInClient;
  readonly Provider?: (props: PropsWithChildren) => ReactNode;
}
