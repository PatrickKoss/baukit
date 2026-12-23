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

/** What `clearSession` of the auth clients takes. */
export interface ClearSessionOptions {
  readonly reason?: 'profile_erased';
  /** Reaches the listeners with the reason `profile_erased`, so they erase this profile only. */
  readonly erased?: ErasedProfile | undefined;
}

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
