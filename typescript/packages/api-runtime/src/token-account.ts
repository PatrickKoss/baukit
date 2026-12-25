import { decodeUnverifiedJwtPayload } from './unverified-display-identity.js';

/** 96 bits of the signature. */
const TOKEN_ID_CHARACTERS = 16;
const SESSION_ID_CHARACTERS = 16;

/** The account an access token names, and which token it was. Nothing here is verified. */
export interface TokenAccount {
  readonly issuer: string;
  readonly subject: string;
  /** `iat` of the token, in seconds. */
  readonly tokenIssuedAt: number;
  /** The end of the signature. It tells two tokens of the same second apart. */
  readonly tokenId: string;
  /** The end of `sid`, when the token has one. Two sessions of one account differ in it. */
  readonly sessionId?: string | undefined;
}

/** The profile that the server erased, as the refused request knew it. */
export interface ErasedProfile {
  /** The confirmed profile the refused request started with. Unset when none was confirmed yet. */
  readonly profileId?: string | undefined;
  /** The account of the refused token. Unset for an opaque token. */
  readonly account?: TokenAccount | undefined;
}

/**
 * What `clearSession` of the auth clients takes. An erasure names the profile, because the client only
 * knows who is signed in when the call arrives, and that can be the next person.
 */
export type ClearSessionOptions =
  | { readonly reason?: undefined; readonly erased?: undefined }
  | {
      readonly reason: 'profile_erased';
      /** Reaches the listeners with the reason `profile_erased`, so they erase this profile only. */
      readonly erased: ErasedProfile;
    };

/**
 * Reads the account of a JWT that the server accepted or refused. Resolves nothing for an opaque
 * token or one without `iss`, `sub`, `iat` or a signature. Use it only to match local data with an
 * answer of the server, never to authorize.
 */
export function unverifiedTokenAccount(token: string): TokenAccount | undefined {
  const payload = decodeUnverifiedJwtPayload(token);
  const signature = token.split('.')[2] ?? '';
  const issuer = payload?.['iss'];
  const subject = payload?.['sub'];
  const tokenIssuedAt = payload?.['iat'];
  if (
    typeof issuer !== 'string' ||
    issuer.trim() === '' ||
    typeof subject !== 'string' ||
    subject.trim() === '' ||
    typeof tokenIssuedAt !== 'number' ||
    !Number.isSafeInteger(tokenIssuedAt) ||
    signature.length < TOKEN_ID_CHARACTERS
  ) {
    return undefined;
  }
  const tokenId = signature.slice(-TOKEN_ID_CHARACTERS);
  const sid = payload?.['sid'];
  const hasSession = typeof sid === 'string' && sid !== '';
  const session = hasSession ? { sessionId: sid.slice(-SESSION_ID_CHARACTERS) } : {};
  return { issuer, subject, tokenIssuedAt, tokenId, ...session };
}

export function refusedAccount(request: Request): TokenAccount | undefined {
  const authorization = request.headers.get('authorization');
  if (authorization === null) return undefined;
  return unverifiedTokenAccount(authorization.replace(/^Bearer /u, ''));
}

/** What `unverifiedTokenAccount` and `unverifiedSignInSessionFromJwt` read, plus the expiry. */
const ACCOUNT_CLAIMS = [
  'iss',
  'sub',
  'iat',
  'exp',
  'sid',
  'o',
  'org_id',
  'role',
  'permissions',
] as const;

export function base64UrlJson(value: unknown): string {
  const ascii = JSON.stringify(value).replace(
    /[\u0080-\uffff]/gu,
    (character) => `\\u${character.charCodeAt(0).toString(16).padStart(4, '0')}`,
  );
  return btoa(ascii).replaceAll('+', '-').replaceAll('/', '_').replace(/=+$/u, '');
}

/**
 * A copy of a JWT that names the same account and that no server accepts. It keeps the end of the
 * signature and the claims that tell accounts apart, and drops the header, the rest of the signature
 * and every other claim, such as an e-mail address. Resolves nothing for an opaque token.
 */
export function withoutTokenCredential(token: string): string | undefined {
  const payload = decodeUnverifiedJwtPayload(token);
  if (payload === undefined) return undefined;
  const claims = Object.fromEntries(
    ACCOUNT_CLAIMS.filter((name) => payload[name] !== undefined).map((name) => [
      name,
      payload[name],
    ]),
  );
  const tokenId = (token.split('.')[2] ?? '').slice(-TOKEN_ID_CHARACTERS);
  return `${base64UrlJson({ alg: 'none' })}.${base64UrlJson(claims)}.${tokenId}`;
}
