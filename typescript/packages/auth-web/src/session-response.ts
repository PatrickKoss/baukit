import { withTimeLimit } from '@baukit/async';

import { isIssuedSession, type IssuedSession } from './browser-session-support.js';
import { OidcError } from '@baukit/api-runtime/oidc-error';

/** An answer whose rest does not arrive in this time counts as one without a body. */
const BODY_TIMEOUT_MS = 10_000;

export async function readJson(response: Response): Promise<unknown> {
  try {
    return (await withTimeLimit(response.json(), BODY_TIMEOUT_MS)) as unknown;
  } catch {
    return undefined;
  }
}

export async function readIssuedSession(response: Response): Promise<IssuedSession> {
  const value = await readJson(response);
  if (!isIssuedSession(value)) {
    throw new OidcError('invalid_token_response');
  }
  return value;
}
