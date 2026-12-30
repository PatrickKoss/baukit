import { notJson } from '@baukit/api-runtime/failure-reports';
import { OidcError } from '@baukit/api-runtime/oidc-error';

import type { NativeOidcEnvironment } from './native-oidc-types.js';
import {
  isTerminalRefreshRejection,
  isTokenResponse,
  readRefusal,
  type ReceivedTokenResponse,
} from './oidc-support.js';
import { withProviderDeadline } from './provider-deadline.js';

type TokenFailureCode = 'refresh_failed' | 'token_exchange_failed';

export interface TokenRequest {
  readonly endpoint: string;
  readonly body: URLSearchParams;
  readonly failureCode: TokenFailureCode;
}

/** Sends one request to the token endpoint. Only a failed refresh can be retryable. */
export function exchangeTokens(
  environment: Pick<NativeOidcEnvironment, 'fetch' | 'now' | 'protocol'>,
  request: TokenRequest,
): Promise<ReceivedTokenResponse> {
  const { failureCode } = request;
  return withProviderDeadline(
    (signal) => requestTokens(environment, request, signal),
    () => new OidcError(failureCode, { retryable: failureCode === 'refresh_failed' }),
  );
}

async function requestTokens(
  environment: Pick<NativeOidcEnvironment, 'fetch' | 'now' | 'protocol'>,
  { endpoint, body, failureCode }: TokenRequest,
  signal: AbortSignal,
): Promise<ReceivedTokenResponse> {
  let response: Response;
  try {
    response = await (environment.protocol?.exchange(endpoint, body, signal) ??
      environment.fetch(endpoint, {
        method: 'POST',
        headers: { 'content-type': 'application/x-www-form-urlencoded' },
        body,
        signal,
      }));
  } catch (cause) {
    throw new OidcError(failureCode, {
      retryable: failureCode === 'refresh_failed',
      ...(cause instanceof OidcError ? { cause } : {}),
    });
  }
  const receivedAt = environment.now();
  if (!response.ok) {
    const { providerError, ...explained } = await readRefusal(response);
    throw new OidcError(failureCode, {
      ...explained,
      status: response.status,
      retryable:
        failureCode === 'refresh_failed' &&
        !isTerminalRefreshRejection(response.status, providerError),
    });
  }
  let value: unknown;
  try {
    value = await response.json();
  } catch {
    throw new OidcError('invalid_token_response', { cause: notJson() });
  }
  if (!isTokenResponse(value)) {
    throw new OidcError('invalid_token_response');
  }
  return { ...value, receivedAt };
}
