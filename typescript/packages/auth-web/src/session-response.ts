import { parseApiErrorEnvelope } from '@baukit/api-runtime';
import { withTimeLimit } from '@baukit/async';

import {
  isIssuedSession,
  readEndSessionUrl,
  type IssuedSession,
} from './browser-session-support.js';
import { notJson } from '@baukit/api-runtime/failure-reports';
import { OidcError } from '@baukit/api-runtime/oidc-error';
import { readReturnRoute } from './return-page.js';

const HTTP_NO_CONTENT = 204;
/** An answer whose rest does not arrive in this time counts as one without a body. */
const BODY_TIMEOUT_MS = 10_000;

async function readJson(response: Response): Promise<unknown> {
  try {
    return (await withTimeLimit(response.json(), BODY_TIMEOUT_MS)) as unknown;
  } catch {
    return undefined;
  }
}

export async function readIssuedSession(response: Response): Promise<IssuedSession> {
  const value = await readJson(response);
  if (value === undefined) throw new OidcError('invalid_token_response', { cause: notJson() });
  if (!isIssuedSession(value)) throw new OidcError('invalid_token_response');
  return value;
}

/** Why the backend refused to renew a session. */
export type SessionEnd = 'refresh_rejected' | 'profile_erased';

/** A 401 ends the session whatever its body says. */
export async function readSessionEnd(response: Response): Promise<SessionEnd> {
  const error = parseApiErrorEnvelope(await readJson(response), response.status);
  return error?.code === 'profile_erased' ? 'profile_erased' : 'refresh_rejected';
}

export interface ExchangedSession extends IssuedSession {
  /** The page that the backend held during the sign-in. */
  readonly returnRoute?: string;
}

export async function readExchangedSession(response: Response): Promise<ExchangedSession> {
  const { returnRoute: received, ...session }: IssuedSession & { readonly returnRoute?: unknown } =
    await readIssuedSession(response);
  const returnRoute = readReturnRoute(received);
  return returnRoute === undefined ? session : { ...session, returnRoute };
}

/** The sign-out page of the provider that a logout answer names. */
export async function readLogoutAnswer(
  response: Response | undefined,
): Promise<string | undefined> {
  if (response === undefined || response.status === HTTP_NO_CONTENT) return undefined;
  return readEndSessionUrl(await readJson(response));
}
