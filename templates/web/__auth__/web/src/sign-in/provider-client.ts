import { unverifiedSignInSessionFromJwt } from '@baukit/api-runtime';
import {
  appearanceStateDecoration,
  type ClearSessionOptions,
  type LoginOptions,
  type LogoutOptions,
  type SessionExpiredEvent,
} from '@baukit/auth-web';

import { appearance } from '../settings/appearance';
import type { SignInPort } from './port';

/** The calls shared by the OIDC, Clerk and WorkOS browser clients. */
export interface ProviderClient {
  hasSession(): boolean;
  /** `stateDecoration` tells the sign-in page the mode of the app. The vendor SDKs take no options. */
  login(options?: LoginOptions): Promise<void>;
  /** Left out by the vendor SDKs, which do not tell. */
  hasCallback?(): boolean;
  opensRegistration?(): boolean;
  handleCallback(): Promise<boolean>;
  accessToken(options?: { readonly forceRefresh?: boolean }): Promise<string | undefined>;
  subscribeSessionExpired(listener: (event: SessionExpiredEvent) => void): () => void;
  /** The vendor SDKs take only `onSignedOut`, WorkOS also `thenLogin` without its `entry`. */
  logout(options?: LogoutOptions): Promise<boolean>;
  clearSession(options?: ClearSessionOptions): void;
}

const inBrowser = (): boolean => typeof window !== 'undefined';

function inAppMode(options: Pick<LoginOptions, 'entry'> = {}): LoginOptions {
  const { mode } = appearance.get();
  return { ...options, stateDecoration: appearanceStateDecoration({ mode }) };
}

function withAppMode(options: LogoutOptions = {}): LogoutOptions {
  const { thenLogin } = options;
  return thenLogin === undefined ? options : { ...options, thenLogin: inAppMode(thenLogin) };
}

/** Builds the client on first use in a browser and maps it onto the port. */
export function createSignInPort(providerLabel: string, create: () => ProviderClient): SignInPort {
  let instance: ProviderClient | undefined;
  const client = (): ProviderClient => (instance ??= create());
  const accessToken = (options: { readonly forceRefresh?: boolean } = {}) =>
    inBrowser() ? client().accessToken(options) : Promise.resolve(undefined);
  return {
    providerLabel,
    hasSession: () => inBrowser() && client().hasSession(),
    hasCallback: () => inBrowser() && client().hasCallback?.() === true,
    opensRegistration: () => inBrowser() && client().opensRegistration?.() === true,
    handleCallback: () => (inBrowser() ? client().handleCallback() : Promise.resolve(false)),
    signIn: (options) => client().login(inAppMode(options)),
    signOut: (options) =>
      inBrowser() ? client().logout(withAppMode(options)) : Promise.resolve(false),
    accessToken,
    session: async () => {
      const token = await accessToken();
      return token === undefined ? undefined : unverifiedSignInSessionFromJwt(token);
    },
    subscribeSessionExpired: (listener) =>
      inBrowser() ? client().subscribeSessionExpired(listener) : () => undefined,
    clearSession: (options) => {
      client().clearSession(options);
    },
  };
}
