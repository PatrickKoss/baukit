import {
  createContext,
  createElement,
  type Dispatch,
  type PropsWithChildren,
  type ReactElement,
  type SetStateAction,
  useCallback,
  useContext,
  useEffect,
  useRef,
  useState,
} from 'react';
{% if context.auth_oidc %}import Constants from 'expo-constants';
import * as AuthSession from 'expo-auth-session';
import * as Crypto from 'expo-crypto';
{% endif %}import { unverifiedSignInSessionFromJwt } from '@baukit/api-runtime';
import { useAsyncAction } from '@baukit/async/react';
import {
  appearanceStateDecoration,
  safeAuthErrorMessage,
  scheduleTokenRenewal,
  type AuthorizationFailureReason,
  type ErasedProfile,
  type OidcSession,
  type SessionExpiredEvent,
  type SessionExpiredReason,
  type SignInOptions,
  type SignOutResult,
} from '@baukit/auth-native';
import { createAccountSession } from '@baukit/auth-native/account';
{% if context.auth_oidc %}import { completeExpoAuthSession, createExpoOidcClient } from '@baukit/auth-native/expo';
{% endif %}{% if context.auth_oidc and context.pwa and not context.web %}import { BrowserSessionClient } from '@baukit/auth-web';
import { Platform } from 'react-native';
{% endif %}
import type { ThemePreference } from './app-preferences';
import { shouldReportRenewalError, signInFeedback } from './auth-feedback';
import { useNextAccount } from './next-account';
import { startSession, type SessionStart } from './session-start';
{% if context.auth_oidc and context.pwa and not context.web %}import { apiBaseUrl } from './api-base-url';
{% endif %}import {
  refusalReason,
  useSignInRefusal,
  type SignInEntry,
  type SignInRefusal,
} from './sign-in-refusal';
{% if context.auth_oidc %}import { appScheme } from './app-scheme';
import { authStorage } from './auth-storage';
import { decorateSignInClient } from './sign-in/client-hook';
{% endif %}{% if context.auth_oidc and context.pwa and not context.web %}import { browserSignInClient } from './sign-in/browser-client';
{% endif %}{% if context.auth_oidc %}import {
  SignInStoppedError,
  type SignInAdapter,
  type SignInClient,
  type SignInOutcome,
  type SignInSession,
} from './sign-in/port';
{% endif %}{% if context.auth_oidc and context.pwa and not context.web %}import { webRedirectUri, webSessionEnvironment } from './sign-in/web-address';
{% endif %}{% if not context.auth_oidc %}import { SignInStoppedError, type SignInOutcome, type SignInSession } from './sign-in/port';
{% endif %}{% if context.auth_oidc %}
import { {% if context.auth_oidc %}MOBILE_OIDC_CLIENT_ID, OIDC_REDIRECT_PATH, {% endif %}PRODUCT_NAME } from './product';

completeExpoAuthSession();

const configuredIssuer: unknown = Constants.expoConfig?.extra?.['oidcIssuer'];
const configuredClientId: unknown = Constants.expoConfig?.extra?.['oidcClientId'];
const configuredAudience: unknown = Constants.expoConfig?.extra?.['oidcAudience'];
const configuredResource: unknown = Constants.expoConfig?.extra?.['oidcResource'];
const configuredScopes: unknown = Constants.expoConfig?.extra?.['oidcScopes'];
const offlineAccess = Constants.expoConfig?.extra?.['oidcOfflineAccess'] !== false;

const scopes =
  typeof configuredScopes === 'string' && configuredScopes.trim()
    ? configuredScopes.trim().split(/\s+/u)
    : ['openid', 'profile', 'email'];
const issuer =
  typeof configuredIssuer === 'string'
    ? configuredIssuer
    : `http://localhost:{{ context.keycloak_host_port }}/realms/${PRODUCT_NAME}`;
const tokenBinding = {
  ...(typeof configuredAudience === 'string' && configuredAudience.trim()
    ? { audience: configuredAudience }
    : {}),
  ...(typeof configuredResource === 'string' && configuredResource.trim()
    ? { resource: configuredResource }
    : {}),
};

function nativeClient(): SignInClient {
  const storageKeyPrefix = `${PRODUCT_NAME}.oidc`;
  const scheme = appScheme();
  const client = createExpoOidcClient(
    {
      issuer,
      clientId: typeof configuredClientId === 'string' ? configuredClientId : MOBILE_OIDC_CLIENT_ID,
      redirectUri: AuthSession.makeRedirectUri({ scheme, path: OIDC_REDIRECT_PATH }),
      scopes,
      ...tokenBinding,
      offlineAccess,
      storageKeyPrefix,
    },
    {
      randomBytes: (size) => Crypto.getRandomBytesAsync(size),
      storage: authStorage,
    },
  );
  return decorateSignInClient(client, {
    storage: authStorage,
    storageKeyPrefix,
    scheme,
  });
}
{% if context.pwa and not context.web %}
const configuredWebClientId: unknown = Constants.expoConfig?.extra?.['oidcWebClientId'];

/** The web build redeems the code through the backend's `/auth/session`, which keeps the refresh token (ADR 0006). */
function browserClient(): SignInClient {
  return browserSignInClient(
    () =>
      new BrowserSessionClient(
        {
          apiBaseUrl,
          issuer,
          clientId:
            typeof configuredWebClientId === 'string'
              ? configuredWebClientId
              : `${PRODUCT_NAME}-web`,
          redirectUri: webRedirectUri(),
          scopes,
          ...tokenBinding,
          offlineAccess,
          storageKeyPrefix: `${PRODUCT_NAME}:oidc`,
        },
        webSessionEnvironment(),
      ),
  );
}
{% endif %}
const signInAdapter: SignInAdapter = {
  providerLabel: 'local Keycloak',
  client: {% if context.pwa and not context.web %}Platform.OS === 'web' ? browserClient() : {% endif %}nativeClient(),
};
{% else %}// Metro swaps this import for ./sign-in/production in production builds (metro.config.js).
import { signInAdapter } from './sign-in/local';
{% endif %}
export const authClient = signInAdapter.client;

/** `anotherSignedIn` says that another account signed in during the sign-out and stays signed in. */
export type SignOutOutcome = SignOutResult & { readonly anotherSignedIn?: true };

export interface ProductAuth {
  readonly accessToken?: string;
  readonly subject?: string;
  /** False until the session is restored, and again while the web build loads the account of another tab. */
  readonly ready: boolean;
  /** True while the web build finishes a sign-in, which can take over a minute. */
  readonly finishingSignIn?: boolean;
  /** True while `finishingSignIn` is, when the page leaves for the registration form of the provider. */
  readonly openingRegistration?: boolean;
  /** True after a sign-in of the web build stopped. The account from before stays signed in. */
  readonly signInStopped?: boolean;
  /**
   * True while the browser remembers an account that the provider could not confirm yet, also after
   * another tab signed in another account. `ready` is false and there is no session. The app asks
   * again by itself.
   */
  readonly sessionUnavailable?: boolean;
  /** Asks the provider at once for the session that `sessionUnavailable` tells about. */
  readonly retrySession?: () => void;
  /** Why the provider refused the last sign-in, until the next one starts. */
  readonly signInRefusal?: SignInRefusal | undefined;
  readonly error?: string;
  readonly announcement?: string;
  readonly sessionExpired: boolean;
  readonly sessionExpiredReason?: SessionExpiredReason;
  /** What the server said about the profile when the reason is `profile_erased`. */
  readonly erased?: ErasedProfile | undefined;
  readonly providerLabel: string;
  /** User and organization read from the access token's claims. */
  readonly session?: SignInSession;
  /**
   * Passes the app's theme to the login page so it opens in the same mode. The entry `register`
   * opens the registration form.
   */
  readonly signIn: (
    appearance?: ThemePreference,
    entry?: SignInEntry,
  ) => Promise<SignInOutcome | undefined>;
  /** Resolves `undefined` when the account is still signed in or an earlier call still runs. */
  readonly signOut: () => Promise<SignOutOutcome | undefined>;
  /** True while `signOut` waits for the provider, which can take most of a minute. */
  readonly signingOut?: boolean;
}

const AuthContext = createContext<ProductAuth | undefined>(undefined);

export function AuthProvider({ children }: PropsWithChildren): ReactElement {
  const auth = useAuthState();
  const content = createElement(AuthContext.Provider, { value: auth }, children);
  return signInAdapter.Provider === undefined
    ? content
    : createElement(signInAdapter.Provider, {}, content);
}

export function useAuth(): ProductAuth {
  const auth = useContext(AuthContext);
  if (auth === undefined) {
    throw new Error('useAuth must be used within AuthProvider.');
  }
  return auth;
}

type Notice = Pick<ProductAuth, 'announcement' | 'error' | 'signInStopped'> & {
  readonly refusedFor?: AuthorizationFailureReason | undefined;
};

const EXPIRED_ANNOUNCEMENT = 'Your session expired. Sign in again to continue.';

type AccountState =
  | { readonly session: OidcSession; readonly ended?: never }
  | { readonly session?: never; readonly ended?: SessionExpiredEvent };

type AccountChange = (account: AccountState) => AccountState;

function withSession(session: OidcSession | undefined): AccountChange {
  if (session !== undefined) return () => ({ session });
  return (account) => (account.session === undefined ? account : {});
}

function withEnd(ended: SessionExpiredEvent): AccountChange {
  return (account) => (account.session === undefined ? { ended } : account);
}

const withoutEnd: AccountChange = (account) => (account.ended === undefined ? account : {});

function onlyError({ error }: Notice): Notice {
  return error === undefined ? {} : { error };
}

interface ClientSessionState {
  readonly account: AccountState;
  readonly setAccount: Dispatch<AccountChange>;
  readonly ready: boolean;
  readonly finishingSignIn: boolean;
  readonly sessionUnavailable: boolean;
  readonly retrySession: () => void;
  readonly openingRegistration: boolean;
  readonly notice: Notice;
  readonly setNotice: Dispatch<SetStateAction<Notice>>;
}

function withError(cause: unknown): (notice: Notice) => Notice {
  const refusedFor = refusalReason(cause);
  if (cause instanceof SignInStoppedError) {
    return (notice) => ({ ...notice, signInStopped: true, refusedFor });
  }
  if (refusedFor !== undefined) return (notice) => ({ ...notice, refusedFor });
  const error = safeAuthErrorMessage(cause);
  return (notice) => ({ ...notice, error });
}

function useClientSession(): ClientSessionState {
  const [account, setAccount] = useState<AccountState>({});
  const [ready, setReady] = useState(false);
  const [isUnconfirmed, setUnconfirmed] = useState(false);
  const start = useRef<SessionStart>(undefined);
  const retrySession = useCallback(() => start.current?.retry(), []);
  const [hasCallback, setHasCallback] = useState(() => authClient.hasCallback?.() === true);
  const [opensRegistration] = useState(
    () => hasCallback && authClient.opensRegistration?.() === true,
  );
  const [notice, setNotice] = useState<Notice>({});

  useEffect(() => {
    let active = true;
    const unsubscribe = authClient.subscribe((nextSession) => {
      if (active) {
        setAccount(withSession(nextSession));
      }
    });
    const unsubscribeExpired = authClient.subscribeSessionExpired((event) => {
      if (active) {
        setAccount(withEnd(event));
        setNotice(onlyError);
      }
    });
    const running = startSession(authClient, {
      onReady: (nextSession) => {
        setAccount(withSession(nextSession));
        setReady(true);
      },
      onUnconfirmed: ({ cause }) => {
        if (cause !== undefined) setNotice(withError(cause));
        setUnconfirmed(true);
      },
      onFailed: (cause) => {
        setNotice(withError(cause));
        setReady(true);
      },
      onNextAccount: () => {
        setAccount(withoutEnd);
        setNotice({});
        setHasCallback(false);
        setUnconfirmed(false);
        setReady(false);
      },
    });
    start.current = running;
    return () => {
      active = false;
      running.stop();
      unsubscribe();
      unsubscribeExpired();
    };
  }, []);

  const isWaiting = !ready && !isUnconfirmed;
  return {
    account,
    setAccount,
    ready,
    finishingSignIn: hasCallback && isWaiting,
    openingRegistration: opensRegistration && isWaiting,
    sessionUnavailable: isUnconfirmed && !ready,
    retrySession,
    notice,
    setNotice,
  };
}

function useTokenRenewal(
  session: OidcSession | undefined,
  setNotice: ClientSessionState['setNotice'],
): void {
  useEffect(() => {
    if (session === undefined) {
      return;
    }
    const { expiresAt } = session;
    return scheduleTokenRenewal({
      expiresAt,
      renew: () => authClient.accessToken({ forceRefresh: true }),
      onError: (cause) => {
        if (shouldReportRenewalError(cause, expiresAt, Date.now())) {
          setNotice(withError(cause));
        }
      },
    });
  }, [session, setNotice]);
}

async function signOutSubject(subject: string | undefined): Promise<SignOutOutcome | undefined> {
  const result = await (subject === undefined
    ? authClient.signOut()
    : createAccountSession(authClient, subject).signOut());
  const signedIn = authClient.session();
  if (result === undefined || signedIn === undefined) return result;
  if (subject !== undefined && signedIn.subject !== subject) {
    return { ...result, anotherSignedIn: true };
  }
  return result.providerLogout === 'failed' ? undefined : result;
}

function useAuthState(): ProductAuth {
  const { account, setAccount, notice, setNotice, ...start } = useClientSession();
  const { session, ended } = account;
  useTokenRenewal(session, setNotice);

  const startSignIn = useCallback(
    async (options: SignInOptions): Promise<SignInOutcome | undefined> => {
      setAccount(withoutEnd);
      setNotice({});
      try {
        const result = await authClient.signIn(options);
        const announcement = signInFeedback(result);
        if (announcement !== undefined) setNotice((previous) => ({ ...previous, announcement }));
        return result;
      } catch (cause) {
        setNotice(withError(cause));
        return undefined;
      }
    },
    [setAccount, setNotice],
  );
  const signIn = useCallback(
    (appearance?: ThemePreference, entry?: SignInEntry) =>
      startSignIn({
        ...(appearance === undefined
          ? {}
          : { stateDecoration: appearanceStateDecoration({ mode: appearance }) }),
        ...(entry === undefined ? {} : { entry }),
      }),
    [startSignIn],
  );
  const { refusedFor, ...shownNotice } = notice;
  const signInRefusal = useSignInRefusal(refusedFor, authClient, startSignIn);

  const subject = session?.subject;
  const {
    runAsync: runSignOut,
    state: signOutState,
    reset: forgetSignOut,
  } = useAsyncAction(useCallback(() => signOutSubject(subject), [subject]));
  useNextAccount(
    subject,
    useCallback(() => {
      forgetSignOut();
      setNotice((previous) => ({ ...previous, signInStopped: false, refusedFor: undefined }));
    }, [forgetSignOut, setNotice]),
  );
  const signOut = useCallback(async (): Promise<SignOutOutcome | undefined> => {
    setNotice({});
    const outcome = await runSignOut();
    if (outcome.status === 'failed') setNotice(withError(outcome.error));
    return outcome.status === 'done' ? outcome.value : undefined;
  }, [runSignOut, setNotice]);

  const signInSession =
    session === undefined ? undefined : unverifiedSignInSessionFromJwt(session.accessToken);
  return {
    providerLabel: signInAdapter.providerLabel,
    ...(signInSession === undefined ? {} : { session: signInSession }),
    ...(session?.accessToken === undefined ? {} : { accessToken: session.accessToken }),
    ...(session?.subject === undefined ? {} : { subject: session.subject }),
    ...start,
    ...(ended === undefined
      ? {}
      : {
          announcement: EXPIRED_ANNOUNCEMENT,
          sessionExpiredReason: ended.reason,
          erased: ended.erased,
        }),
    ...shownNotice,
    signInRefusal,
    sessionExpired: ended !== undefined,
    signIn,
    signOut,
    signingOut: signOutState.status === 'running',
  };
}
