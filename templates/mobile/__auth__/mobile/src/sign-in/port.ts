import type {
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

/** The calls the app makes on a sign-in adapter, whichever provider sits behind it. */
export interface SignInClient {
  readonly session: () => OidcSession | undefined;
  /** Whether `initialize` finishes a sign-in of the web build. Read it before that call. */
  readonly hasCallback?: () => boolean;
  readonly initialize: () => Promise<OidcSession | undefined>;
  readonly subscribe: (listener: (session: OidcSession | undefined) => void) => () => void;
  readonly subscribeSessionExpired: (listener: (event: SessionExpiredEvent) => void) => () => void;
  readonly accessToken: (options?: {
    readonly forceRefresh?: boolean;
  }) => Promise<string | undefined>;
  readonly signIn: (options?: SignInOptions) => Promise<SignInOutcome>;
  readonly signOut: () => Promise<SignOutResult>;
  readonly clearSession: (options?: ClearSessionOptions) => Promise<void>;
}

/** One adapter per build. `Provider` wraps the app when the SDK needs React context. */
export interface SignInAdapter {
  readonly providerLabel: string;
  readonly client: SignInClient;
  readonly Provider?: (props: PropsWithChildren) => ReactNode;
}
