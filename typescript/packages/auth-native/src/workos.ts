import {
  NativeOidcClient,
  OidcError,
  type NativeOidcConfig,
  type NativeOidcEnvironment,
  type NativeTokenProtocol,
} from './index.js';

const MILLISECONDS = 1_000;

export interface TokenTiming {
  readonly subject: string;
  /** The claim `exp` in epoch milliseconds, by the clock of the server. */
  readonly expiresAt: number;
  /** The time from `iat` to `exp`, which no clock changes. Unset for a token without a usable `iat`. */
  readonly lifetimeMs?: number;
}

/** Reads scheduling claims only. The backend verifies the token before accepting it. */
export function tokenTiming(token: string): TokenTiming {
  try {
    const encoded = token.split('.')[1];
    if (encoded === undefined) throw new OidcError('invalid_token_response');
    const value: unknown = JSON.parse(
      globalThis.atob(encoded.replaceAll('-', '+').replaceAll('_', '/')),
    );
    if (
      typeof value !== 'object' ||
      value === null ||
      !('sub' in value) ||
      !('exp' in value) ||
      typeof value.sub !== 'string' ||
      value.sub.length === 0 ||
      typeof value.exp !== 'number' ||
      !Number.isFinite(value.exp)
    ) {
      throw new OidcError('invalid_token_response');
    }
    const issuedAt = 'iat' in value && typeof value.iat === 'number' ? value.iat : NaN;
    return {
      subject: value.sub,
      expiresAt: value.exp * MILLISECONDS,
      ...(value.exp > issuedAt ? { lifetimeMs: (value.exp - issuedAt) * MILLISECONDS } : {}),
    };
  } catch {
    throw new OidcError('invalid_token_response');
  }
}

/**
 * When a token expires by the clock of the device, which can differ from the clock of the server.
 * `receivedAt` is the time of the device at the receipt. A token that the provider issued for this
 * request lives its whole lifetime from then on. One from a cache can be older, so its `exp` counts
 * as long as it fits the lifetime. A token without `iat` always counts by its `exp`.
 */
export function localTokenExpiry(
  { expiresAt, lifetimeMs }: TokenTiming,
  receivedAt: number,
  { justIssued }: { readonly justIssued: boolean },
): number {
  if (lifetimeMs === undefined) return expiresAt;
  const left = expiresAt - receivedAt;
  const isPlausible = left > 0 && left <= lifetimeMs;
  return !justIssued && isPlausible ? expiresAt : receivedAt + lifetimeMs;
}

function workosProtocol(
  config: NativeOidcConfig,
  environment: NativeOidcEnvironment,
): NativeTokenProtocol {
  const base = config.issuer.replace(/\/+$/u, '');
  return {
    async logout(session, redirectUri) {
      const encoded = session.accessToken.split('.')[1];
      if (encoded === undefined) throw new OidcError('invalid_token_response');
      const claims: unknown = JSON.parse(
        globalThis.atob(encoded.replaceAll('-', '+').replaceAll('_', '/')),
      );
      if (
        typeof claims !== 'object' ||
        claims === null ||
        !('sid' in claims) ||
        typeof claims.sid !== 'string' ||
        claims.sid.length === 0
      )
        throw new OidcError('invalid_token_response');
      const url = new URL(`${base}/user_management/sessions/logout`);
      url.searchParams.set('session_id', claims.sid);
      url.searchParams.set('return_to', redirectUri);
      return environment.browser.endSession({ url: url.toString(), redirectUri });
    },
    discover: () =>
      Promise.resolve({
        issuer: base,
        authorizationEndpoint: `${base}/user_management/authorize?provider=authkit`,
        tokenEndpoint: `${base}/user_management/authenticate`,
        userInfoEndpoint: `${base}/user_management/users`,
      }),
    async exchange(endpoint, body, signal) {
      const payload = Object.fromEntries(body);
      delete payload['scope'];
      const response = await environment.fetch(endpoint, {
        method: 'POST',
        headers: { 'content-type': 'application/json' },
        body: JSON.stringify(payload),
        ...(signal === undefined ? {} : { signal }),
      });
      if (!response.ok) return response;
      const value: unknown = await response.json();
      if (
        typeof value !== 'object' ||
        value === null ||
        !('access_token' in value) ||
        typeof value.access_token !== 'string'
      )
        throw new OidcError('invalid_token_response');
      const receivedAt = environment.now();
      const expiresAt = localTokenExpiry(tokenTiming(value.access_token), receivedAt, {
        justIssued: true,
      });
      return new Response(
        JSON.stringify({
          ...value,
          expires_in: Math.max(0, (expiresAt - receivedAt) / MILLISECONDS),
        }),
        {
          status: response.status,
          headers: { 'content-type': 'application/json' },
        },
      );
    },
    subject: (token) => Promise.resolve(tokenTiming(token).subject),
  };
}

/**
 * AuthKit public-client PKCE, without an API key in the application bundle. It takes no `locale`,
 * because the page of AuthKit follows the language of the device.
 * https://workos.com/docs/authkit/hosted-ui/localization
 */
export function createWorkOsNativeClient(
  config: Omit<NativeOidcConfig, 'locale'>,
  environment: NativeOidcEnvironment,
): NativeOidcClient {
  return new NativeOidcClient(
    { refreshOnRestore: true, ...config, locale: () => undefined },
    {
      ...environment,
      protocol: workosProtocol(config, environment),
    },
  );
}
