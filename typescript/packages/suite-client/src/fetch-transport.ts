import { isNonEmptyString, isRecord } from '@baukit/type-guards';
import { SuiteFlowError, type SuiteRequestOptions, type SuiteTransport } from './api.js';

const EMPTY_STATUSES: ReadonlySet<number> = new Set([202, 204]);

async function responseError(response: Response): Promise<SuiteFlowError> {
  let body: unknown;
  try {
    body = await response.json();
  } catch (cause) {
    return new SuiteFlowError('suite_unavailable', { cause });
  }
  const error = isRecord(body) ? body['error'] : undefined;
  if (!isRecord(error) || !isNonEmptyString(error['code']))
    return new SuiteFlowError('suite_unavailable');
  return new SuiteFlowError(error['code'], { details: error['details'] });
}

/**
 * A JSON transport over the product's authenticated fetch. An unsuccessful response throws with the
 * `code` and `details` of the Baukit error envelope, or with `suite_unavailable` without one.
 */
export function suiteFetchTransport(options: {
  /** `createApiRuntime` and `createApiFetch` of `@baukit/api-runtime` return it with `sessionSubject`. */
  readonly fetch: {
    (input: string, init: RequestInit & SuiteRequestOptions): Promise<Response>;
    readonly accountBound: true;
  };
  /** Goes in front of every path, such as `/api/v1`. */
  readonly basePath: string;
}): SuiteTransport {
  return {
    accountBound: options.fetch.accountBound,
    async request(method, path, body, { passNetworkHold } = {}): Promise<unknown> {
      const response = await options.fetch(`${options.basePath}${path}`, {
        method,
        headers: {
          Accept: 'application/json',
          ...(body === undefined ? {} : { 'Content-Type': 'application/json' }),
        },
        ...(body === undefined ? {} : { body: JSON.stringify(body) }),
        ...(passNetworkHold === true ? { passNetworkHold } : {}),
      });
      if (!response.ok) throw await responseError(response);
      return EMPTY_STATUSES.has(response.status) ? undefined : await response.json();
    },
  };
}
