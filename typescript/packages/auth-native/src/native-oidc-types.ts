import type { ErasedProfile } from '@baukit/api-runtime';
import type { AuthorizationFailureReason } from '@baukit/api-runtime/authorization-failure';

export type {
  ClearSessionOptions,
  ErasedProfile,
  TokenAccount as SessionAccount,
} from '@baukit/api-runtime';

export interface NativeOidcConfig {
  readonly issuer: string;
  readonly clientId: string;
  readonly redirectUri: string;
  readonly audience?: string;
  readonly resource?: string;
  /** `openid` is prepended when omitted. Defaults to `openid profile email`. */
  readonly scopes?: readonly string[];
  /** Adds `offline_access` to the requested scopes. Defaults to false. */
  readonly offlineAccess?: boolean;
  /**
   * The language the app shows, for example `() => i18n.resolvedLanguage`, sent as `ui_locales`. Read at
   * every sign-in. A value that is no language tag and an error of the function send nothing.
   */
  readonly locale?: () => string | undefined;
  /** Defaults to `redirectUri`. */
  readonly postLogoutRedirectUri?: string;
  /** Defaults to 30 seconds. */
  readonly refreshLeewaySeconds?: number;
  /** Refreshes an expired stored session during `initialize()`. Defaults to false. */
  readonly refreshOnRestore?: boolean;
  /** Overrides the issuer/client-specific prefix. Only ASCII letters, digits, '.', '-' and '_' are allowed. */
  readonly storageKeyPrefix?: string;
}

export interface OidcProviderMetadata {
  readonly issuer: string;
  readonly authorizationEndpoint: string;
  readonly tokenEndpoint: string;
  readonly userInfoEndpoint: string;
  readonly endSessionEndpoint?: string;
}

export interface OidcSession {
  /** Immutable OIDC subject obtained from the authenticated UserInfo response. */
  readonly subject: string;
  readonly accessToken: string;
  readonly refreshToken?: string;
  readonly idToken?: string;
  readonly issuedAt: number;
  readonly expiresAt: number;
}

export interface SignInOptions {
  /** Forwarded to the browser flow, for example `appearanceStateDecoration({ mode: 'dark' })`. */
  readonly stateDecoration?: readonly string[];
  /** `register` opens the provider's registration form with `prompt=create`. */
  readonly entry?: 'login' | 'register';
  /**
   * Asks for the password with `prompt=login` although the person is signed in, for an action that needs
   * a recent sign-in. The session goes on until the new one starts. `register` ignores it.
   */
  readonly freshLogin?: boolean;
}

export type SignInResult =
  | { readonly status: 'success'; readonly subject: string }
  | { readonly status: 'cancelled'; readonly reason: 'cancel' | 'dismiss' };

export type SignOutResult =
  | { readonly providerLogout: 'completed' }
  | { readonly providerLogout: 'unavailable' }
  | { readonly providerLogout: 'failed' };

export type SessionExpiredReason = 'refresh_rejected' | 'refresh_unavailable' | 'profile_erased';

export interface SessionExpiredEvent {
  readonly type: 'session-expired';
  readonly reason: SessionExpiredReason;
  /** What `clearSession` got. Only with the reason `profile_erased`. */
  readonly erased?: ErasedProfile;
}

export interface SecureStoragePort {
  get(key: string): Promise<string | null>;
  set(key: string, value: string): Promise<void>;
  delete(key: string): Promise<void>;
}

/** What only the process that opened the sign-in page knows. Both values are secret until the answer. */
export interface StartedAuthorization {
  readonly state: string;
  readonly codeVerifier: string;
}

export interface AuthorizationRequest {
  readonly authorizationEndpoint: string;
  readonly clientId: string;
  readonly redirectUri: string;
  readonly scopes: readonly string[];
  readonly audience?: string;
  readonly resource?: string;
  readonly prompt?: 'login' | 'create';
  /** Language tags separated by spaces, for the parameter `ui_locales`. */
  readonly uiLocales?: string;
  /** Segments a decorating browser flow puts in front of its random state. Other flows ignore them. */
  readonly stateDecoration?: readonly string[];
  /** Await it before the page opens. Without the call a new process cannot finish the sign-in. */
  readonly beforeOpen?: (started: StartedAuthorization) => Promise<void>;
}

export type AuthorizationResult =
  | { readonly type: 'cancel' }
  | { readonly type: 'dismiss' }
  | {
      readonly type: 'error';
      /** Why the provider refused. Counts as `other` when absent. */
      readonly reason?: AuthorizationFailureReason;
    }
  | {
      readonly type: 'success';
      readonly code: string;
      readonly state: string;
      readonly expectedState: string;
      readonly codeVerifier: string;
    };

export interface EndSessionRequest {
  readonly url: string;
  readonly redirectUri: string;
}

/** AuthSession-like browser seam. Implementations own S256 PKCE and transaction state creation. */
export interface BrowserFlowPort {
  authorize(request: AuthorizationRequest): Promise<AuthorizationResult>;
  endSession(request: EndSessionRequest): Promise<boolean>;
}

export type FetchPort = (input: string, init?: RequestInit) => Promise<Response>;

export interface NativeTokenProtocol {
  discover(): Promise<OidcProviderMetadata>;
  /** `signal` aborts when the client stops waiting for the provider. */
  exchange(endpoint: string, body: URLSearchParams, signal?: AbortSignal): Promise<Response>;
  subject(accessToken: string): Promise<string>;
  logout?(session: OidcSession, redirectUri: string): Promise<boolean>;
}

export interface NativeOidcEnvironment {
  readonly protocol?: NativeTokenProtocol;
  readonly fetch: FetchPort;
  readonly storage: SecureStoragePort;
  readonly browser: BrowserFlowPort;
  /**
   * The last link that opened the app, `null` without one. With it `initialize()` finishes a sign-in
   * whose process the system ended while the page was open. The client then keeps the state and the
   * verifier of an open page in `storage` for at most ten minutes.
   */
  readonly startLink?: () => string | null;
  readonly now: () => number;
}
