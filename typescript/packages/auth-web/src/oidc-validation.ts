import { isRecord } from '@baukit/type-guards';

import { notJson, refusalCause } from '@baukit/api-runtime/failure-reports';
import { OidcError } from '@baukit/api-runtime/oidc-error';
import { normalizeIssuer, requiredUrl } from './oidc-helpers.js';
import type { OidcProviderMetadata } from './oidc-client.js';
import { withAbort } from './session-turns.js';

/** A provider that does not answer cannot keep the page in a sign-in. */
const DISCOVERY_TIMEOUT_MS = 10_000;

export interface RawProviderMetadata {
  readonly issuer: string;
  readonly authorization_endpoint: string;
  readonly token_endpoint: string;
  readonly end_session_endpoint?: string;
}

export function isProviderMetadata(value: unknown): value is RawProviderMetadata {
  if (
    !isRecord(value) ||
    typeof value['issuer'] !== 'string' ||
    typeof value['authorization_endpoint'] !== 'string' ||
    typeof value['token_endpoint'] !== 'string' ||
    (value['end_session_endpoint'] !== undefined &&
      typeof value['end_session_endpoint'] !== 'string')
  ) {
    return false;
  }
  try {
    requiredUrl(value['authorization_endpoint'], 'OIDC authorization endpoint');
    requiredUrl(value['token_endpoint'], 'OIDC token endpoint');
    if (value['end_session_endpoint'] !== undefined) {
      requiredUrl(value['end_session_endpoint'], 'OIDC end-session endpoint');
    }
    return true;
  } catch {
    return false;
  }
}

export function discoverProvider(
  issuer: string,
  fetchImplementation: typeof globalThis.fetch,
): Promise<OidcProviderMetadata> {
  return withAbort(DISCOVERY_TIMEOUT_MS, (signal) =>
    readProvider(issuer, fetchImplementation, signal),
  );
}

async function readProvider(
  issuer: string,
  fetchImplementation: typeof globalThis.fetch,
  signal: AbortSignal,
): Promise<OidcProviderMetadata> {
  let response: Response;
  try {
    response = await fetchImplementation(`${issuer}/.well-known/openid-configuration`, { signal });
  } catch {
    throw new OidcError('discovery_failed');
  }
  if (!response.ok) {
    throw new OidcError('discovery_failed', {
      status: response.status,
      ...(await refusalCause(response)),
    });
  }
  let value: unknown;
  try {
    value = await response.json();
  } catch {
    if (signal.aborted) throw new OidcError('discovery_failed');
    throw new OidcError('invalid_discovery_document', { cause: notJson() });
  }
  if (!isProviderMetadata(value)) {
    throw new OidcError('invalid_discovery_document');
  }
  if (normalizeIssuer(value.issuer) !== issuer) {
    throw new OidcError('issuer_mismatch');
  }
  return {
    issuer,
    authorizationEndpoint: value.authorization_endpoint,
    tokenEndpoint: value.token_endpoint,
    ...(value.end_session_endpoint === undefined
      ? {}
      : { endSessionEndpoint: value.end_session_endpoint }),
  };
}
