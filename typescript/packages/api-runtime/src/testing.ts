import { base64UrlJson } from './token-account.js';

export type {
  ApiAnswer,
  ApiCall,
  RefusalAnswer,
  SuccessAnswer,
  SuccessBody,
  UnreadableAnswer,
} from './testing-answers.js';

/** 256 bytes as base64url, the size of an RS256 signature. */
const SIGNATURE_CHARACTERS = 342;
const TOKEN_LIFETIME_SECONDS = 300;
const FNV_OFFSET = 0x811c9dc5;
const FNV_PRIME = 0x01000193;

/** `undefined` leaves a claim out of the token. */
export interface FakeAccessTokenClaims {
  readonly sub: string | undefined;
  /** Defaults to `https://id.example.test`. */
  readonly iss?: string | undefined;
  /** In seconds. Defaults to now. */
  readonly iat?: number | undefined;
  /** In seconds. Defaults to 5 minutes after `iat`. */
  readonly exp?: number | undefined;
  readonly [claim: string]: unknown;
}

/**
 * A JWT with the shape of a real access token, for tests. No server accepts its signature. It names an
 * account for `unverifiedTokenAccount`, so an app under test finds the data of this account when the
 * server says that the profile is erased. The same claims give the same token, and other claims
 * another signature.
 */
export function fakeAccessToken(claims: FakeAccessTokenClaims): string {
  const iat = claims.iat ?? Math.floor(Date.now() / 1_000);
  const payload = {
    iss: 'https://id.example.test',
    iat,
    exp: iat + TOKEN_LIFETIME_SECONDS,
    ...claims,
  };
  const signed = `${base64UrlJson({ alg: 'RS256', typ: 'JWT' })}.${base64UrlJson(payload)}`;
  return `${signed}.${fakeSignature(signed)}`;
}

function fakeSignature(signed: string): string {
  let signature = '';
  for (let block = 0; signature.length < SIGNATURE_CHARACTERS; block += 1) {
    signature += fnv1a(`${String(block)}.${signed}`);
  }
  return signature.slice(0, SIGNATURE_CHARACTERS);
}

function fnv1a(text: string): string {
  let hash = FNV_OFFSET;
  for (const character of text) {
    hash = Math.imul(hash ^ (character.codePointAt(0) ?? 0), FNV_PRIME) >>> 0;
  }
  return hash.toString(16).padStart(8, '0');
}
