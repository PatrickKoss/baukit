import { createApiRuntime } from '@baukit/api-runtime';
import type {
  AccountBoundApiRuntime,
  ApiEnvironmentConfig,
  ApiRuntimeOptions,
  FetchImplementation,
  TokenAccount,
} from '@baukit/api-runtime';

/** The profile the server erased, as the refused request knew it. */
export interface ErasedProfile {
  readonly profileId?: string | undefined;
  readonly account?: TokenAccount | undefined;
}

export interface AuthTokenClient {
  clearSession(options?: {
    readonly reason?: 'profile_erased';
    readonly erased?: ErasedProfile;
  }): void | Promise<void>;
  accessToken(options?: { readonly forceRefresh?: boolean }): Promise<string | undefined>;
}

export interface AuthenticatedApiOptions extends ApiEnvironmentConfig {
  readonly auth: AuthTokenClient;
  readonly fetch?: FetchImplementation;
  readonly cooldown?: ApiRuntimeOptions['cooldown'];
  readonly onProfileErased?: () => void | Promise<void>;
  /** Deletes the local data of a profile that may not be signed in. It must keep the session. */
  readonly onOtherProfileErased?: (erased: ErasedProfile) => void | Promise<void>;
  /** Confirmed profile ID. A request never goes on for another one, see `account_changed`. */
  readonly sessionSubject: () => string | undefined;
  readonly traceparentProvider?: ApiRuntimeOptions['traceparentProvider'];
}

/** Composes token refresh with the runtime's explicit one-replay 401 handshake. */
export function createAuthenticatedApiRuntime(
  options: AuthenticatedApiOptions,
): AccountBoundApiRuntime {
  return createApiRuntime({
    baseUrl: options.baseUrl,
    environment: options.environment,
    sessionSubject: options.sessionSubject,
    ...(options.cooldown === undefined ? {} : { cooldown: options.cooldown }),
    ...(options.fetch === undefined ? {} : { fetch: options.fetch }),
    ...(options.traceparentProvider === undefined
      ? {}
      : { traceparentProvider: options.traceparentProvider }),
    tokenProvider: async () => (await options.auth.accessToken()) ?? null,
    onProfileErased: async ({ subject, refusedAccount }) => {
      await options.auth.clearSession({
        reason: 'profile_erased',
        erased: { profileId: subject, account: refusedAccount },
      });
      await options.onProfileErased?.();
    },
    onOtherProfileErased: ({ subject, refusedAccount }) =>
      options.onOtherProfileErased?.({ profileId: subject, account: refusedAccount }),
    onUnauthorized: async ({ canRetry }) => {
      if (!canRetry) {
        return 'handled';
      }
      const token = await options.auth.accessToken({ forceRefresh: true });
      return token === undefined ? 'handled' : 'retry-once';
    },
  });
}
