import { unverifiedSignInSessionFromJwt } from '@baukit/api-runtime';
import { ignoreFailure } from '@baukit/async';
import type { OidcSession } from '@baukit/auth-native';
import Constants from 'expo-constants';
import * as Linking from 'expo-linking';
import { Platform } from 'react-native';

import type { SignInClientHookOptions } from './client-hook';
import type { SignInClient } from './port';
import { registerSignInRedirector } from './redirect-hook';

export const QA_SESSION_BOOTSTRAP_PATH = 'qa-session-bootstrap';
const DEFAULT_EXPIRES_IN_SECONDS = 300;
const MAX_EXPIRES_IN_SECONDS = 86_400;

export function isQaSessionBootstrapEnabled(): boolean {
  return Platform.OS !== 'web' && Constants.expoConfig?.extra?.['qaSessionBootstrap'] === true;
}

export function redirectQaSessionBootstrapPath(path: string, scheme: string): string | undefined {
  const route = path.split(/[?#]/, 1)[0];
  if (
    route === `${scheme}://${QA_SESSION_BOOTSTRAP_PATH}` ||
    route === `/${QA_SESSION_BOOTSTRAP_PATH}`
  ) {
    return '/';
  }
  return undefined;
}

function parseExpiresInSeconds(raw: string | null): number | undefined {
  const parsed = raw === null || raw.trim() === '' ? DEFAULT_EXPIRES_IN_SECONDS : Number(raw);
  if (!Number.isFinite(parsed) || parsed <= 0 || parsed > MAX_EXPIRES_IN_SECONDS) {
    return undefined;
  }
  return parsed;
}

export function parseQaSessionBootstrapUrl(
  url: string,
  scheme: string,
  now: number = Date.now(),
): OidcSession | undefined {
  const hashIndex = url.indexOf('#');
  if (hashIndex < 0) return undefined;
  if (redirectQaSessionBootstrapPath(url.slice(0, hashIndex), scheme) === undefined) {
    return undefined;
  }
  const params = new URLSearchParams(url.slice(hashIndex + 1));
  const accessToken = params.get('access_token')?.trim() ?? '';
  if (accessToken === '') return undefined;
  const subject = unverifiedSignInSessionFromJwt(accessToken)?.user.id;
  if (typeof subject !== 'string' || subject === '') return undefined;
  const expiresIn = parseExpiresInSeconds(params.get('expires_in'));
  if (expiresIn === undefined) return undefined;
  return {
    subject,
    accessToken,
    issuedAt: now,
    expiresAt: now + Math.round(expiresIn * 1000),
  };
}

/**
 * QA-only session bootstrap hook for Maestro flows. Metro swaps `src/sign-in/client-hook.ts`
 * to this module only when `BAUKIT_QA_BUILD=1` and `APP_VARIANT` is unset.
 */
export function decorateSignInClient(
  base: SignInClient,
  options: SignInClientHookOptions,
): SignInClient {
  const enabled = options.enabled ?? isQaSessionBootstrapEnabled();
  if (!enabled || Platform.OS === 'web') {
    return base;
  }

  const now = options.now ?? Date.now;
  const sessionKey = `${options.storageKeyPrefix}.session`;
  let bootstrapped: OidcSession | undefined;
  const listeners = new Set<(session: OidcSession | undefined) => void>();

  const session = (): OidcSession | undefined => bootstrapped ?? base.session();

  const emit = (next: OidcSession | undefined): void => {
    for (const listener of listeners) {
      listener(next);
    }
  };

  const applyUrl = async (url: string | null): Promise<OidcSession | undefined> => {
    if (url === null) return undefined;
    const parsed = parseQaSessionBootstrapUrl(url, options.scheme, now());
    if (parsed === undefined) return undefined;
    await options.storage.set(sessionKey, JSON.stringify(parsed));
    bootstrapped = parsed;
    emit(parsed);
    return parsed;
  };

  registerSignInRedirector((path) => redirectQaSessionBootstrapPath(path, options.scheme));

  base.subscribe((next) => {
    if (next !== undefined) bootstrapped = undefined;
    emit(next);
  });

  Linking.addEventListener('url', ({ url }) => {
    void ignoreFailure(applyUrl(url), 'QA session bootstrap URL handling failed');
  });

  return {
    session,
    initialize: async () => {
      const initialUrl = await Linking.getInitialURL();
      const seeded = await applyUrl(initialUrl);
      const restored = await base.initialize();
      return seeded ?? bootstrapped ?? restored;
    },
    subscribe: (listener) => {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
    subscribeSessionExpired: (listener) => base.subscribeSessionExpired(listener),
    subscribeFailure: (listener) => base.subscribeFailure(listener),
    accessToken: (tokenOptions) => {
      if (bootstrapped !== undefined && tokenOptions?.forceRefresh !== true) {
        return Promise.resolve(bootstrapped.accessToken);
      }
      return base.accessToken(tokenOptions);
    },
    signIn: (signInOptions) => base.signIn(signInOptions),
    signOut: async () => {
      bootstrapped = undefined;
      const result = await base.signOut();
      emit(session());
      return result;
    },
    clearSession: async (clearOptions) => {
      bootstrapped = undefined;
      await base.clearSession(clearOptions);
      emit(session());
    },
  };
}
